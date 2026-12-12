use std::cell::RefCell;

use garcon_base::{interactive_deadline::read_before, keyed_lock::LockAborted};
use garcon_chats::{
    agent_schedule_controller::AgentScheduleError,
    script_operations::{
        schedule,
        tickets::{self, TicketOperationError, TicketOperationSource},
    },
    workspace_reads::{self, ChatListAccess},
};
use garcon_contract::{
    project_resolution::ProjectResolution,
    script::ScriptSchedule,
    ticket_commands::{MarkupTicketMutationPayload, TicketMutationPayload, TicketReadPayload},
    workspace_reads::{ListChatsRequest, ReadChatRequest, SearchTranscriptsRequest},
};

use super::*;

struct Authorized {
    approvals: Rc<ScriptApprovalBroker>,
    operation: ScriptOperation,
    permit: RefCell<Option<ScriptAuthorization>>,
    proof: RefCell<Option<ScriptDisclosureGuard>>,
    check: ScriptDisclosureGuard,
    deadline: Instant,
}

impl Authorized {
    fn check(&self) -> ExecutorResult<()> {
        if Instant::now() >= self.deadline || !(self.check)() {
            Err(LockAborted.into())
        } else {
            Ok(())
        }
    }

    fn admit(&self) -> ExecutorResult<()> {
        self.check()?;
        let permit = self.permit.take().ok_or(LockAborted)?;
        let proof = self.approvals.recheck(permit, &self.operation)?;
        let approvals = self.approvals.clone();
        self.proof.replace(Some(Rc::new(move || {
            approvals.recheck_disclosure(&proof).is_ok()
        })));
        Ok(())
    }
}

impl Operations {
    pub(super) async fn list_chats(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ListChatsRequest,
        parent: Option<&str>,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let mut input = input.clone();
        let key = if let Some(parent) = parent {
            input.filter = Some(format!("parent:{parent}"));
            ScriptPermissionKey::Children
        } else {
            ScriptPermissionKey::ListChats
        };
        let authority = self
            .read_authority(request, key, "List selected chats", &input)
            .await?;
        let revision = self.scope.chats.ownership_revision();
        let result = tokio::time::timeout_at(
            authority.deadline,
            workspace_reads::list_chats(
                &self.scope.chats,
                &self.projector,
                &input,
                ChatListAccess {
                    executor_id: None,
                    transcript_previews: false,
                },
                garcon_contract::script::SCRIPT_MAX_VALUE_BYTES - 1024,
                request.signal,
            ),
        )
        .await
        .ok()
        .and_then(Result::ok);
        let answer = result
            .filter(|_| self.scope.chats.ownership_revision() == revision)
            .filter(|page| {
                parent.is_none_or(|parent| {
                    page.items.iter().all(|item| {
                        self.scope
                            .chats
                            .get_chat(&item.chat_id)
                            .is_some_and(|entry| {
                                garcon_chats::agent_delegation::is_direct_delegated_child(
                                    parent,
                                    &item.chat_id,
                                    entry.parent_chat_id.as_deref(),
                                )
                            })
                    })
                })
            })
            .ok_or_else(|| read_error(request.index))
            .map(|page| {
                if parent.is_some() {
                    ScriptCallResult::Children(page)
                } else {
                    ScriptCallResult::ListChats(page)
                }
            });
        Ok(ScriptHostOutcome {
            answer,
            disclosure: authority.proof.take(),
            after_result: None,
            effect: None,
        })
    }

    pub(super) async fn search_transcripts(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &SearchTranscriptsRequest,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let authority = self
            .read_authority(
                request,
                ScriptPermissionKey::SearchTranscripts,
                "Search selected transcripts",
                input,
            )
            .await?;
        let revision = self.scope.chats.ownership_revision();
        let result = tokio::time::timeout_at(
            authority.deadline,
            workspace_reads::search_transcripts(
                (&self.scope.chats, &self.projector, self.search.as_ref()),
                input,
                ChatListAccess {
                    executor_id: None,
                    transcript_previews: true,
                },
                garcon_contract::script::SCRIPT_MAX_VALUE_BYTES - 1024,
                request.signal,
            ),
        )
        .await
        .ok()
        .and_then(Result::ok);
        let answer = result
            .filter(|_| self.scope.chats.ownership_revision() == revision)
            .ok_or_else(|| read_error(request.index))
            .map(|page| ScriptCallResult::SearchTranscripts(Box::new(page.search)));
        Ok(ScriptHostOutcome {
            answer,
            disclosure: authority.proof.take(),
            after_result: None,
            effect: None,
        })
    }

    pub(super) async fn read_chat(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &ReadChatRequest,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let captured =
            capture_target(&self.scope, &input.chat_id).ok_or_else(|| read_error(request.index))?;
        let mut input = input.clone();
        if input
            .transcript_view_id
            .as_ref()
            .is_some_and(|view| view != &captured.view_id)
        {
            return Err(read_error(request.index));
        }
        input.transcript_view_id = Some(captured.view_id.clone());
        let authority = self
            .read_authority(
                request,
                ScriptPermissionKey::ReadChat,
                "Read a window in the selected chat",
                &(&input, &captured),
            )
            .await?;
        let still_captured =
            || capture_target(&self.scope, &input.chat_id).as_ref() == Some(&captured);
        if !still_captured() {
            return Err(read_error(request.index));
        }
        let result = tokio::time::timeout_at(
            authority.deadline,
            workspace_reads::read_chat(
                &self.scope.chats,
                self.pages.as_ref(),
                &input,
                ChatListAccess {
                    executor_id: Some(&captured.executor_id),
                    transcript_previews: true,
                },
                garcon_contract::script::SCRIPT_MAX_VALUE_BYTES - 1024,
                request.signal,
            ),
        )
        .await
        .ok()
        .and_then(Result::ok);
        let answer = result
            .filter(|_| still_captured())
            .ok_or_else(|| read_error(request.index))
            .map(ScriptCallResult::ReadChat);
        let proof = authority.proof.take().map(|proof| {
            let scope = self.scope.clone();
            let guard: ScriptDisclosureGuard = Rc::new(move || {
                proof() && capture_target(&scope, &captured.chat_id).as_ref() == Some(&captured)
            });
            guard
        });
        Ok(ScriptHostOutcome {
            answer,
            disclosure: proof,
            after_result: None,
            effect: None,
        })
    }

    async fn read_authority(
        &self,
        request: &ScriptHostRequest<'_>,
        key: ScriptPermissionKey,
        summary: &str,
        query: &impl serde::Serialize,
    ) -> Result<Authorized, ScriptResultError> {
        let error = || read_error(request.index);
        let authority = self
            .authorize_workspace(
                request,
                key,
                summary,
                vec![serde_json::to_string(query).map_err(|_| error())?],
                digest(query).map_err(|_| error())?,
            )
            .await?;
        authority.admit().map_err(|_| error())?;
        Ok(authority)
    }

    async fn authorize_workspace(
        &self,
        request: &ScriptHostRequest<'_>,
        key: ScriptPermissionKey,
        summary: &str,
        details: Vec<String>,
        exact_digest: [u8; 32],
    ) -> Result<Authorized, ScriptResultError> {
        let origin = &request.invocation.origin;
        let function = function_name(&request.call);
        let source = to_policy_origin(origin).map_err(|_| {
            workspace_error(
                request.index,
                "SCRIPT_ORIGIN_STALE",
                "The script origin is unavailable.",
            )
        })?;
        let exact_digest =
            digest(&(&request.call, exact_digest)).map_err(|_| read_error(request.index))?;
        let session_scope_digest = if matches!(
            &request.call,
            ScriptCall::TicketWrite {
                payload: TicketMutationPayload::CommentDelete { .. },
                ..
            }
        ) {
            None
        } else {
            Some(digest(&(function, exact_digest)).map_err(|_| read_error(request.index))?)
        };
        let operation = ScriptOperation {
            request_ordinal: request.invocation.ordinal,
            call_index: request.index,
            rules: vec![key],
            exact_digest,
            session_scope_digest,
            presentation: ScriptApprovalPresentation {
                summary: summary.into(),
                details,
            },
        };
        let permit = self.ask(request, &source, &operation).await?;
        let check = Rc::new({
            let scope = self.scope.clone();
            let origin = origin.clone();
            let signal = request.signal.clone();
            move || !signal.is_cancelled() && scope.is_current(&origin)
        });
        Ok(Authorized {
            approvals: self.approvals.clone(),
            operation,
            permit: RefCell::new(Some(permit)),
            proof: RefCell::default(),
            check,
            deadline: request.budget.deadline(),
        })
    }

    pub(super) async fn schedule_prompt(
        &self,
        request: &ScriptHostRequest<'_>,
        schedule: &ScriptSchedule,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let chat = request.invocation.origin.ledger_key.chat_id();
        let authority = self
            .authorize_workspace(
                request,
                ScriptPermissionKey::Schedule,
                "Schedule a prompt in this chat",
                vec![
                    format!("Chat {chat}"),
                    serde_json::to_string(schedule).map_err(|_| schedule_error(request.index))?,
                ],
                digest(&(chat, schedule)).map_err(|_| schedule_error(request.index))?,
            )
            .await?;
        let scheduled = schedule::schedule(
            chat,
            schedule.clone(),
            || authority.admit(),
            async |target, guard| self.scheduled.schedule_script_prompt(target, guard).await,
        )
        .await;
        let (answer, status, schedule_id, next_run_at) = match scheduled {
            Ok(scheduled) => (
                Ok(ScriptCallResult::Schedule(scheduled.clone())),
                ScriptEffectStatus::Accepted,
                Some(scheduled.schedule_id),
                Some(scheduled.next_run_at),
            ),
            Err(AgentScheduleError::OutcomeUnknown { schedule_id, .. }) => (
                Err(workspace_error(
                    request.index,
                    "SCHEDULE_UNKNOWN",
                    "The schedule may have been created.",
                )),
                ScriptEffectStatus::Unknown,
                Some(schedule_id),
                None,
            ),
            Err(_) => (
                Err(schedule_error(request.index)),
                ScriptEffectStatus::Rejected,
                None,
                None,
            ),
        };
        Ok(ScriptHostOutcome {
            answer,
            disclosure: authority.proof.take(),
            after_result: None,
            effect: Some(ScriptEffect::Schedule {
                call_index: request.index,
                status,
                schedule_id,
                next_run_at,
            }),
        })
    }

    pub(super) async fn read_ticket(
        &self,
        request: &ScriptHostRequest<'_>,
        payload: &TicketReadPayload,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let service = self
            .tickets
            .service()
            .map_err(|_| ticket_unavailable(request.index))?;
        let chat = request.invocation.origin.ledger_key.chat_id();
        let authority = self
            .authorize_workspace(
                request,
                ScriptPermissionKey::ReadTickets,
                "Read chat-scoped tickets",
                vec![
                    format!("Chat {chat}"),
                    serde_json::to_string(payload)
                        .map_err(|_| ticket_unavailable(request.index))?,
                ],
                digest(&(service.store_id(), payload))
                    .map_err(|_| ticket_unavailable(request.index))?,
            )
            .await?;
        let answer = tickets::read(service, chat, payload.clone(), request.signal, || {
            authority.admit()
        })
        .await
        .map_err(|error| ticket_error(request.index, &error));
        Ok(ScriptHostOutcome {
            answer,
            effect: None,
            disclosure: authority.proof.take(),
            after_result: None,
        })
    }

    pub(super) async fn write_ticket(
        &self,
        request: &ScriptHostRequest<'_>,
        reference: Option<&str>,
        payload: &MarkupTicketMutationPayload,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let service = self
            .tickets
            .service()
            .map_err(|_| ticket_unavailable(request.index))?;
        let origin = &request.invocation.origin;
        let chat = origin.ledger_key.chat_id();
        let source = self
            .scope
            .chats
            .get_chat(chat)
            .ok_or_else(|| ticket_unavailable(request.index))?;
        let infer_project = matches!(payload, TicketMutationPayload::Create { input } if input.project.project.is_none());
        let inspected = async || -> ExecutorResult<String> {
            let result = self
                .scope
                .executors
                .inspect_project(
                    source.project_path.clone(),
                    Some(&origin.scope.executor_id),
                    Some(read_before(
                        Some(
                            garcon_js::performance_now_ms()
                                + request
                                    .budget
                                    .deadline()
                                    .saturating_duration_since(Instant::now())
                                    .as_secs_f64()
                                    * 1000.0,
                        ),
                        Some(request.signal.clone()),
                    )),
                )
                .await?;
            match result {
                ProjectResolution::Available {
                    effective_project_key,
                } => Ok(effective_project_key),
                ProjectResolution::Unavailable { .. } => {
                    Err("Ticket project is unavailable".into())
                }
            }
        };
        let project = if infer_project {
            Some(
                inspected()
                    .await
                    .map_err(|_| ticket_unavailable(request.index))?,
            )
        } else {
            None
        };
        let authority = self
            .authorize_workspace(
                request,
                ScriptPermissionKey::WriteTickets,
                "Change a ticket",
                vec![
                    serde_json::to_string(payload)
                        .map_err(|_| ticket_unavailable(request.index))?,
                    project
                        .clone()
                        .unwrap_or_else(|| "Use the explicit ticket target".into()),
                ],
                digest(&(service.store_id(), reference, payload, &project))
                    .map_err(|_| ticket_unavailable(request.index))?,
            )
            .await?;
        let check = || {
            authority.check()?;
            if self
                .scope
                .chats
                .get_chat(chat)
                .is_none_or(|current| current.project_path != source.project_path)
            {
                return Err(LockAborted.into());
            }
            Ok(())
        };
        let result = tickets::write(
            service,
            TicketOperationSource {
                chat_id: chat,
                transcript_view_id: origin.view_id.as_str(),
                ordinal: request.invocation.ordinal,
                call_index: request.index,
            },
            reference,
            payload.clone(),
            request.signal,
            check,
            || authority.admit(),
            async || {
                let current = inspected().await?;
                if project.as_ref() != Some(&current) {
                    return Err(LockAborted.into());
                }
                Ok(current)
            },
        )
        .await;
        let (answer, status, receipt) = match result {
            Ok(receipt) => (
                Ok(ScriptCallResult::TicketWrite(receipt.clone())),
                ScriptEffectStatus::Accepted,
                Some(receipt),
            ),
            Err(error) => (
                Err(ticket_error(request.index, &error)),
                if matches!(error, TicketOperationError::Unknown { .. }) {
                    ScriptEffectStatus::Unknown
                } else {
                    ScriptEffectStatus::Rejected
                },
                None,
            ),
        };
        Ok(ScriptHostOutcome {
            answer,
            disclosure: authority.proof.take(),
            after_result: None,
            effect: Some(ScriptEffect::TicketWrite {
                call_index: request.index,
                status,
                reference: reference.map(str::to_owned),
                receipt,
            }),
        })
    }
}

fn ticket_error(index: u32, error: &TicketOperationError) -> ScriptResultError {
    match error {
        TicketOperationError::Refused { code, .. } => {
            workspace_error(index, code.as_str(), "The ticket operation was refused.")
        }
        TicketOperationError::Unknown { .. } => workspace_error(
            index,
            "TICKET_OUTCOME_UNKNOWN",
            "The ticket write may have completed.",
        ),
    }
}

fn ticket_unavailable(index: u32) -> ScriptResultError {
    workspace_error(
        index,
        "TICKET_UNAVAILABLE",
        "The ticket store or approved project is unavailable.",
    )
}

fn schedule_error(index: u32) -> ScriptResultError {
    workspace_error(index, "SCHEDULE_REFUSED", "The schedule was not created.")
}

fn workspace_error(index: u32, code: &str, message: &str) -> ScriptResultError {
    ScriptResultError {
        function: None,
        phase: ScriptErrorPhase::Host,
        code: code.into(),
        message: message.into(),
        line: None,
        call_index: Some(index),
    }
}

fn read_error(index: u32) -> ScriptResultError {
    workspace_error(
        index,
        "WORKSPACE_READ_REFUSED",
        "The selected workspace read could not be completed.",
    )
}
