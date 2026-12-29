use super::*;
use crate::workflows::{SavedChange, WorkflowHelp};
use garcon_contract::script::{
    ScriptCall as Call, ScriptCallResult as Answer, ScriptStartWorkflow, WorkflowReceipt,
};
use garcon_contract::workflows::workflow_json_digest;
use garcon_stores::workflows::{
    errors::WorkflowStoreErrorKind,
    records::{PublishRequest, Receipt},
};

const MISSING: &str =
    "No child workflow with this ID. list_child_workflows() shows the ones of this chat.";
const UNAVAILABLE: &str = "Workflows are unavailable.";
const UNATTENDED: &str = "The plan needs an approval, and nobody can answer in this turn.";
const CHANGED: &str = "The workflow or its inputs changed after the approval. Start it again.";

enum Write<'a> {
    Saved(SavedChange),
    Start(&'a ScriptStartWorkflow, String),
    Help(&'a ChatId, WorkflowHelp),
    Stop(&'a ChatId),
}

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
            Call::CreateSavedWorkflow(_)
                | Call::UpdateSavedWorkflow(_)
                | Call::DeleteSavedWorkflow(_)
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
        let read = |answer, disclosure| {
            self.check_request(request)?;
            Ok(ScriptHostOutcome {
                answer: Ok(answer),
                effect: None,
                disclosure,
                after_result: None,
            })
        };
        let mut mode = ScriptApprovalMode::Policy;
        let (write, presentation) = match &request.call {
            Call::GetSavedWorkflow(r) => {
                return read(
                    Answer::GetSavedWorkflow(
                        service
                            .read_saved(&r.workflow_id, request.signal)
                            .await
                            .map_err(|m| fail(&m))?
                            .0,
                    ),
                    None,
                );
            }
            Call::ListSavedWorkflows { limit, offset } => {
                return read(
                    Answer::ListSavedWorkflows(
                        service
                            .list_saved(*limit, *offset, request.signal)
                            .await
                            .map_err(|_| fail(UNAVAILABLE))?,
                    ),
                    None,
                );
            }
            Call::ListChildWorkflows { limit, offset } => {
                return read(
                    Answer::ListChildWorkflows(
                        service
                            .list_for_chat(chat, |r| self.scope.disclose(r), *limit, *offset)
                            .await
                            .map_err(|_| fail(UNAVAILABLE))?,
                    ),
                    None,
                );
            }
            Call::GetChildWorkflow {
                run_id,
                offset,
                limit_bytes,
            } => {
                linked(run_id)?;
                let page = service
                    .journal
                    .run_page(run_id.to_string(), None)
                    .await
                    .map_err(|_| fail(UNAVAILABLE))?
                    .ok_or_else(|| fail(MISSING))?;
                linked(run_id)?;
                let rights = page
                    .detail
                    .snapshot
                    .chat_rights
                    .clone()
                    .filter(|r| &r.chat_id == chat)
                    .ok_or_else(|| fail(MISSING))?;
                let show = self.scope.disclose(&rights);
                let result = if show {
                    let ids = self
                        .scope
                        .chats
                        .snapshot()
                        .workflow_parents
                        .iter()
                        .filter(|(_, parent)| *parent == run_id)
                        .map(|(id, _)| id.clone())
                        .collect();
                    let steps = if page.detail.summary.status
                        == garcon_stores::workflows::records::RunStatus::Active
                    {
                        service
                            .journal
                            .attention_steps(run_id.to_string())
                            .await
                            .map_err(|_| fail(UNAVAILABLE))?
                    } else {
                        Vec::new()
                    };
                    crate::workflows::child_details(page, ids, steps, *offset, *limit_bytes)
                } else {
                    crate::workflows::child_summary(&page.detail, false)
                }
                .map_err(|e| fail(&e.to_string()))?;
                let scope = self.scope.clone();
                let id = run_id.clone();
                let guard: ScriptDisclosureGuard = Rc::new(move || {
                    service.linked(&rights.chat_id, &id) && (!show || scope.disclose(&rights))
                });
                return read(Answer::GetChildWorkflow(Box::new(result)), Some(guard));
            }
            Call::CreateSavedWorkflow(_)
            | Call::UpdateSavedWorkflow(_)
            | Call::DeleteSavedWorkflow(_) => {
                let (change, presentation) = service
                    .plan_saved_change(&request.call, request.signal)
                    .await
                    .map_err(|m| fail(&m))?;
                (Write::Saved(change), presentation)
            }
            Call::StartChildWorkflow(input) => {
                let prepared = service
                    .plan_script(chat, input, request.signal)
                    .await
                    .map_err(|m| fail(&m))?;
                rules = prepared.rules;
                if prepared.exact {
                    mode = ScriptApprovalMode::ExactTarget;
                }
                (
                    Write::Start(input, prepared.identity),
                    prepared.presentation,
                )
            }
            Call::AnswerChildWorkflow { run_id, .. } | Call::RetryChildWorkflow { run_id, .. } => {
                linked(run_id)?;
                let (help, presentation) = service
                    .plan_help(run_id.as_str(), &request.call, |rights| {
                        &rights.chat_id == chat && self.scope.disclose(rights)
                    })
                    .await
                    .map_err(|message| fail(&message))?;
                linked(run_id)?;
                if matches!(help, WorkflowHelp::Retry { exact: true, .. }) {
                    mode = ScriptApprovalMode::ExactTarget;
                }
                (Write::Help(run_id, help), presentation)
            }
            Call::StopChildWorkflow { run_id } => {
                linked(run_id)?;
                let run = service
                    .journal
                    .run_summary(run_id.to_string())
                    .await
                    .map_err(|_| fail(MISSING))?;
                (
                    Write::Stop(run_id),
                    ScriptApprovalPresentation {
                        workflow: None,
                        summary: format!("Stop workflow {}", run.name),
                        details: vec![run_id.to_string()],
                    },
                )
            }
            _ => return Err(fail(UNAVAILABLE)),
        };
        let intent = workflow_json_digest(match &write {
            Write::Saved(change) => match change {
                SavedChange::Save { head, bundle, .. } => {
                    serde_json::json!([request.call, null, [head, null, bundle.digest]])
                }
                SavedChange::Delete { summary, paused } => {
                    serde_json::json!([request.call, null, [summary.revision, paused, null]])
                }
            },
            Write::Start(_, identity) => serde_json::json!([request.call, identity, null]),
            Write::Help(_, _) => serde_json::json!([request.call, presentation, null]),
            Write::Stop(_) => serde_json::json!([request.call, null, null]),
        });
        let operation = ScriptOperation {
            request_ordinal: request.invocation.ordinal,
            call_index: request.index,
            rules,
            exact_digest: digest(&intent).map_err(|_| fail(UNAVAILABLE))?,
            session_scope_digest: None,
            presentation,
        };
        if matches!(write, Write::Help(..)) && !operation.bounded() {
            return Err(fail(
                "The question, answer, prompt or input data is too large to show in full. Ask a person to act in the run view.",
            ));
        }
        let permit = self
            .authorize_and_save_chat_data(request, &caller, &operation, mode)
            .await
            .map_err(|mut e| {
                match e.code.as_str() {
                    "USER_DENIED" if saving => e.message = "The change was not approved.".into(),
                    "USER_DENIED" => e.message = "The plan was not approved.".into(),
                    "PERMISSION_DENIED"
                        if caller.profile != ScriptTurnProfile::Interactive
                            && request
                                .denial
                                .borrow()
                                .as_ref()
                                .is_some_and(|(_, cause)| *cause == DenialCause::TurnProfile) =>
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
        let recheck = || self.recheck_approval(request, permit, &operation);
        let guard;
        let (run_id, result) = match write {
            Write::Saved(change) => {
                let result = match change {
                    SavedChange::Save {
                        summary,
                        bundle,
                        head,
                    } => {
                        guard = recheck()?;
                        self.check_request(request)?;
                        service
                            .journal
                            .publish(PublishRequest {
                                receipt,
                                definition_id: summary.workflow_id.clone(),
                                name: summary.name.clone(),
                                expected_head: head,
                                bundle: *bundle,
                            })
                            .await
                            .map(|_| {
                                if head.is_none() {
                                    Answer::CreateSavedWorkflow(summary)
                                } else {
                                    Answer::UpdateSavedWorkflow(summary)
                                }
                            })
                    }
                    SavedChange::Delete { summary, paused } => {
                        let retirement = service
                            .prepare_saved_deletion(&summary.workflow_id, paused, request.signal)
                            .await
                            .map_err(|m| fail(&m))?;
                        guard = recheck()?;
                        self.check_request(request)?;
                        retirement
                            .commit(receipt, summary.revision)
                            .await
                            .map(|_| Answer::DeleteSavedWorkflow(summary))
                    }
                };
                (
                    None,
                    result.map_err(|e| match e.kind {
                        WorkflowStoreErrorKind::Conflict
                        | WorkflowStoreErrorKind::Invalid
                        | WorkflowStoreErrorKind::NotFound
                        | WorkflowStoreErrorKind::StaleVersion => Some(e.message),
                        _ => None,
                    }),
                )
            }
            Write::Start(input, identity) => {
                let current = service
                    .plan_script(chat, input, request.signal)
                    .await
                    .map_err(|_| fail(CHANGED))?;
                if current.identity != identity {
                    return Err(fail(CHANGED));
                }
                guard = recheck()?;
                let (start, _reservation) = service
                    .prepare_script_start(current, receipt)
                    .map_err(|_| fail("The workflow could not be prepared."))?;
                let run_id = ChatId::parse_str(&start.run_id).map_err(|_| fail(UNAVAILABLE))?;
                self.check_request(request)?;
                let result = service.start_registered(start).await.map(|_| {
                    Answer::StartChildWorkflow(WorkflowReceipt {
                        run_id: run_id.clone(),
                    })
                });
                (Some(run_id), result.map_err(|_| None))
            }
            Write::Help(run_id, help) => {
                let (current, presentation) = service
                    .plan_help(run_id.as_str(), &request.call, |rights| {
                        &rights.chat_id == chat && self.scope.disclose(rights)
                    })
                    .await
                    .map_err(|message| fail(&message))?;
                if current != help || presentation != operation.presentation {
                    return Err(fail(CHANGED));
                }
                guard = recheck()?;
                linked(run_id)?;
                self.check_request(request)?;
                let result = service
                    .apply_help(run_id, help, receipt, request.signal)
                    .await;
                (
                    Some(run_id.clone()),
                    result.map_err(|e| match e.kind {
                        WorkflowStoreErrorKind::Conflict
                        | WorkflowStoreErrorKind::Invalid
                        | WorkflowStoreErrorKind::NotFound
                        | WorkflowStoreErrorKind::StaleVersion => Some(e.message),
                        _ => None,
                    }),
                )
            }
            Write::Stop(run_id) => {
                guard = recheck()?;
                linked(run_id)?;
                self.check_request(request)?;
                let result = service
                    .stop_run(run_id.to_string(), receipt)
                    .await
                    .map(|_| {
                        Answer::StopChildWorkflow(WorkflowReceipt {
                            run_id: run_id.clone(),
                        })
                    });
                (
                    Some(run_id.clone()),
                    result.map_err(|e| {
                        e.downcast_ref::<garcon_interface::domain_error::DomainError>()
                            .filter(|reason| {
                                reason.code
                                    == garcon_contract::error_codes::ErrorCode::WORKFLOW_CONFLICT
                            })
                            .map(|reason| reason.message.clone())
                    }),
                )
            }
        };
        let (status, answer) = match result {
            Ok(answer) => (
                ScriptEffectStatus::Accepted,
                self.check_request(request).map(|_| answer),
            ),
            Err(Some(message)) => (ScriptEffectStatus::Rejected, Err(fail(&message))),
            Err(None) => (
                ScriptEffectStatus::Unknown,
                Err(fail(if saving {
                    "The saved workflow outcome is unknown. Check list_saved_workflows() before acting again."
                } else {
                    "The workflow outcome is unknown. Check list_child_workflows() before acting again."
                })),
            ),
        };
        Ok(ScriptHostOutcome {
            answer,
            effect: Some(ScriptEffect::Workspace {
                call_index: request.index,
                operation: request.call.function(),
                run_id,
                status,
            }),
            disclosure: Some(guard),
            after_result: None,
        })
    }
}
