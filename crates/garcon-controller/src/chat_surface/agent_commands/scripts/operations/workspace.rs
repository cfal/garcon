use std::cell::RefCell;

use garcon_base::keyed_lock::LockAborted;
use garcon_chats::{
    agent_schedule_controller::AgentScheduleError,
    chat_list_projector::ChatListProjector,
    script_operations::{
        schedule,
        tickets::{self, TicketOperationError, TicketOperationSource},
    },
    store::{ChatOwnership, ChatRegistry},
    workspace_reads::{self, ChatListAccess, ChatSearchDep},
};
use garcon_contract::{
    chat_filter_query::{
        CHAT_FILTER_OPERATORS, chat_filter_operators_with_session, tokenize_chat_filter,
    },
    chat_search::ChatSearchResponse,
    error_codes::ErrorCode,
    garcon_command_results::{AgentScheduleFailureReason, AgentScheduleOutcome},
    script::{SCRIPT_MAX_VALUE_BYTES, ScriptChatListPage, ScriptFunction, ScriptSchedule},
    ticket_commands::{MarkupTicketMutationPayload, TicketMutationPayload, TicketReadPayload},
    workspace_reads::{ListChatsRequest, SearchTranscriptsRequest},
};
use garcon_interface::domain_error::as_domain_error;
use tokio_util::sync::CancellationToken;

use super::*;

pub(super) fn workspace_rules(function: ScriptFunction) -> Vec<ScriptPermissionKey> {
    function.permission().into_iter().collect()
}

mod answers;
mod discovery;
mod exports;
mod forks;
mod metadata;
mod read_chat;
mod rows;
pub(super) mod schedules;
#[cfg(test)]
mod tests;

pub(super) use crate::script_permissions::broker::approval_preview;

fn ticket_change_preview(payload: &MarkupTicketMutationPayload) -> serde_json::Result<String> {
    let mut preview = payload.clone();
    let text = match &mut preview {
        TicketMutationPayload::Create { input } => Some(&mut input.description),
        TicketMutationPayload::Update(update) => update.patch.description.as_mut(),
        TicketMutationPayload::Comment { body, .. }
        | TicketMutationPayload::CommentEdit { body, .. } => Some(body),
        TicketMutationPayload::Close { comment, .. } => comment.as_mut(),
        _ => None,
    };
    if let Some(text) = text {
        *text = approval_preview(std::mem::take(text));
    }
    serde_json::to_string(&preview)
}

pub(super) fn workspace_effect(
    call_index: u32,
    operation: ScriptFunction,
    status: ScriptEffectStatus,
) -> ScriptEffect {
    ScriptEffect::Workspace {
        run_id: None,
        call_index,
        operation,
        status,
    }
}

struct Authorized {
    list_executor: Option<String>,
    approvals: Rc<ScriptApprovalBroker>,
    operation: ScriptOperation,
    permit: RefCell<Option<ScriptAuthorization>>,
    proof: RefCell<Option<ScriptDisclosureGuard>>,
    check: ScriptDisclosureGuard,
    prior_disclosure: ScriptDisclosureGuard,
    replaced: Rc<ReplacedOwners>,
    deadline: Instant,
}

impl Authorized {
    fn check(&self) -> ExecutorResult<()> {
        if Instant::now() >= self.deadline || !(self.prior_disclosure)() || !(self.check)() {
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

    fn take_disclosure(&self, target: ScriptDisclosureGuard) -> Option<ScriptDisclosureGuard> {
        let proof = self.proof.take()?;
        let source = self.check.clone();
        Some(Rc::new(move || source() && proof() && target()))
    }

    fn reject(
        &self,
        index: u32,
        error: ScriptResultError,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let disclosure = self
            .take_disclosure(Rc::new(|| true))
            .ok_or_else(|| read_error(index))?;
        if !disclosure() {
            return Err(read_error(index));
        }
        Ok(ScriptHostOutcome {
            answer: Err(error),
            disclosure: Some(disclosure),
            after_result: None,
            effect: None,
        })
    }

    async fn run_read<F>(
        &self,
        index: u32,
        target_current: ScriptDisclosureGuard,
        read: impl FnOnce(ScriptDisclosureGuard) -> F,
    ) -> Result<ScriptHostOutcome, ScriptResultError>
    where
        F: Future<Output = ExecutorResult<ScriptCallResult>>,
    {
        let (result, disclosure) = self.read_checked(index, target_current, read).await?;
        Ok(read_outcome(index, result, disclosure))
    }

    async fn read_checked<T, F>(
        &self,
        index: u32,
        target_current: ScriptDisclosureGuard,
        read: impl FnOnce(ScriptDisclosureGuard) -> F,
    ) -> Result<(ExecutorResult<T>, ScriptDisclosureGuard), ScriptResultError>
    where
        F: Future<Output = ExecutorResult<T>>,
    {
        let refused = || read_failure(index, self.deadline);
        let disclosure = self.take_disclosure(target_current).ok_or_else(refused)?;
        let read_current: ScriptDisclosureGuard = Rc::new({
            let disclosure = disclosure.clone();
            let prior = self.prior_disclosure.clone();
            move || prior() && disclosure()
        });
        let current = || Instant::now() < self.deadline && read_current();
        if !current() {
            return Err(refused());
        }
        let result = tokio::time::timeout_at(self.deadline, read(read_current.clone()))
            .await
            .map_err(|_| refused())?;
        if !current() {
            return Err(refused());
        }
        Ok((result, disclosure))
    }

    async fn run_registry_read<T>(
        &self,
        index: u32,
        read: impl Future<Output = ExecutorResult<T>>,
        bind: impl FnOnce(T) -> (ScriptCallResult, ScriptDisclosureGuard),
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let (result, source) = self.read_checked(index, Rc::new(|| true), |_| read).await?;
        let (result, disclosure) = match result {
            Ok(page) => {
                let (answer, targets) = bind(page);
                let disclosure: ScriptDisclosureGuard = Rc::new(move || source() && targets());
                (Ok(answer), disclosure)
            }
            Err(error) => (Err(error), source),
        };
        if !disclosure() {
            return Err(read_error(index));
        }
        Ok(read_outcome(index, result, disclosure))
    }
}

struct ReturnedChat {
    id: String,
    executor_id: String,
    ownership: ChatOwnership,
    parent_revision: u64,
    epoch: String,
}

impl ReturnedChat {
    fn capture(
        registry: &ChatRegistry,
        id: &str,
        executor_id: Option<&str>,
    ) -> ExecutorResult<Self> {
        let current = registry.script_policy(id).ok_or(LockAborted)?;
        if executor_id.is_some_and(|expected| expected != current.executor_id) {
            return Err(LockAborted.into());
        }
        Ok(Self {
            id: id.into(),
            parent_revision: registry.parent_revision(id).ok_or(LockAborted)?,
            ownership: registry
                .chat_ownership(id, &current.executor_id)
                .ok_or(LockAborted)?,
            executor_id: current.executor_id,
            epoch: current.agent_ownership_epoch,
        })
    }

    fn is_current(&self, registry: &ChatRegistry, replaced: &ReplacedOwners) -> bool {
        let owned_by = |epoch: &str| {
            registry
                .script_policy(&self.id)
                .is_some_and(|policy| policy.agent_ownership_epoch == epoch)
        };
        let ownership = registry.chat_ownership(&self.id, &self.executor_id);
        match replaced.change(&self.id, &self.epoch) {
            OwnChange::None => ownership.as_ref() == Some(&self.ownership) && owned_by(&self.epoch),
            OwnChange::HandedOff(successor) => ownership.is_some() && owned_by(&successor.epoch),
            OwnChange::Deleted => !registry.has_chat(&self.id),
        }
    }

    fn is_child_of(&self, registry: &ChatRegistry, parent: &str) -> bool {
        registry.parent_revision(&self.id) == Some(self.parent_revision)
            && registry.get_chat(&self.id).is_some_and(|entry| {
                garcon_chats::agent_delegation::is_direct_delegated_child(
                    parent,
                    &self.id,
                    entry.parent_chat_id.as_deref(),
                )
            })
    }
}

fn retain_bound<T, B>(items: &mut Vec<T>, bind: impl Fn(&T) -> Option<B>) -> Vec<B> {
    let mut bindings = Vec::with_capacity(items.len());
    items.retain(|item| {
        let Some(binding) = bind(item) else {
            return false;
        };
        bindings.push(binding);
        true
    });
    bindings
}

fn bind_list(
    registry: Rc<ChatRegistry>,
    replaced: Rc<ReplacedOwners>,
    mut page: ScriptChatListPage,
    parent: Option<&str>,
) -> (ScriptCallResult, ScriptDisclosureGuard) {
    let targets = retain_bound(&mut page.items, |item| {
        ReturnedChat::capture(&registry, &item.chat_id, Some(&item.executor_id)).ok()
    });
    let answer = if parent.is_some() {
        ScriptCallResult::ListChildChats(page)
    } else {
        ScriptCallResult::ListChats(page)
    };
    let parent = parent.map(str::to_owned);
    (
        answer,
        Rc::new(move || {
            targets.iter().all(|target| {
                target.is_current(&registry, &replaced)
                    && parent.as_deref().is_none_or(|parent| {
                        !registry.has_chat(&target.id) || target.is_child_of(&registry, parent)
                    })
            })
        }),
    )
}

fn bind_search(
    registry: Rc<ChatRegistry>,
    replaced: Rc<ReplacedOwners>,
    index: Rc<dyn ChatSearchDep>,
    mut page: ChatSearchResponse,
    executor: Option<&str>,
) -> (ScriptCallResult, ScriptDisclosureGuard) {
    let before = page.results.len();
    let hits = retain_bound(&mut page.results, |hit| {
        let chat = ReturnedChat::capture(&registry, &hit.chat_id, executor).ok()?;
        Some((chat, hit.transcript_view_id.clone()))
    });
    page.removed_stale_result_count += (before - hits.len()) as u64;
    let failures = retain_bound(&mut page.index.failed_chats, |failure| {
        ReturnedChat::capture(&registry, &failure.chat_id, executor).ok()
    });
    page.index.failed_chat_count = failures.len() as u64 + page.index.failed_chats_omitted_count;
    (
        ScriptCallResult::SearchTranscripts(Box::new(page)),
        Rc::new(move || {
            hits.iter().all(|(chat, view)| {
                chat.is_current(&registry, &replaced)
                    && if registry.has_chat(&chat.id) {
                        index
                            .validate_result_view(&chat.id, view)
                            .is_ok_and(|valid| valid)
                    } else {
                        index.enabled()
                    }
            }) && failures
                .iter()
                .all(|chat| chat.is_current(&registry, &replaced))
        }),
    )
}

fn check_script_filter(index: u32, filter: Option<&str>) -> Result<(), ScriptResultError> {
    for term in tokenize_chat_filter(filter.unwrap_or_default()) {
        if term.quoted_word() {
            continue;
        }
        let Some((operator, value)) = term.text.split_once(':') else {
            continue;
        };
        let (signed, operator) = operator
            .strip_prefix('-')
            .or_else(|| operator.strip_prefix('!'))
            .map_or((false, operator), |operator| (true, operator));
        if !signed
            && (CHAT_FILTER_OPERATORS
                .iter()
                .any(|known| operator.eq_ignore_ascii_case(known))
                || operator.eq_ignore_ascii_case("session")
                || value.starts_with("//")
                || operator.len() == 1 && (value.starts_with('\\') || value.starts_with('/')))
            || !operator
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphabetic)
            || !operator
                .bytes()
                .all(|byte| byte.is_ascii_alphabetic() || byte == b'_' || byte == b'-')
        {
            continue;
        }
        return Err(workspace_error(
            index,
            "VALIDATION_FAILED",
            &format!(
                "The filter contains an unknown operator. Use one of: {}. Quote a word that contains a colon to search for it as text.",
                chat_filter_operators_with_session()
            ),
        ));
    }
    Ok(())
}

async fn run_list(
    authority: &Authorized,
    index: u32,
    (registry, projector): (&Rc<ChatRegistry>, &ChatListProjector),
    input: &ListChatsRequest,
    parent: Option<&str>,
    signal: &CancellationToken,
) -> Result<ScriptHostOutcome, ScriptResultError> {
    authority
        .check()
        .map_err(|_| read_failure(index, authority.deadline))?;
    if let Err(error) = check_script_filter(index, input.filter.as_deref()) {
        return authority.reject(index, error);
    }
    authority
        .run_registry_read(
            index,
            workspace_reads::script_chat_list(
                registry,
                projector,
                input,
                ChatListAccess {
                    executor_id: authority.list_executor.as_deref(),
                    transcript_previews: parent.is_none(),
                },
                parent,
                SCRIPT_MAX_VALUE_BYTES - 512,
                signal,
            ),
            |page| bind_list(registry.clone(), authority.replaced.clone(), page, parent),
        )
        .await
}

async fn run_search(
    authority: &Authorized,
    index: u32,
    (registry, projector, search): (&Rc<ChatRegistry>, &ChatListProjector, Rc<dyn ChatSearchDep>),
    input: &SearchTranscriptsRequest,
    signal: &CancellationToken,
) -> Result<ScriptHostOutcome, ScriptResultError> {
    authority
        .check()
        .map_err(|_| read_failure(index, authority.deadline))?;
    if let Err(error) = check_script_filter(index, input.filter.as_deref()) {
        return authority.reject(index, error);
    }
    authority
        .run_registry_read(
            index,
            workspace_reads::script_search_transcripts(
                (registry, projector, search.as_ref()),
                input,
                ChatListAccess {
                    executor_id: authority.list_executor.as_deref(),
                    transcript_previews: true,
                },
                SCRIPT_MAX_VALUE_BYTES - 1024,
                signal,
            ),
            |page| {
                bind_search(
                    registry.clone(),
                    authority.replaced.clone(),
                    search.clone(),
                    page,
                    authority.list_executor.as_deref(),
                )
            },
        )
        .await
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
            None
        } else {
            Some(ScriptPermissionKey::ReadChats)
        };
        let authority = self
            .read_authority(request, key, "List selected chats", &input)
            .await?;
        run_list(
            &authority,
            request.index,
            (&self.scope.chats, &self.projector),
            &input,
            parent,
            request.signal,
        )
        .await
    }

    pub(super) async fn search_transcripts(
        &self,
        request: &ScriptHostRequest<'_>,
        input: &SearchTranscriptsRequest,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        let authority = self
            .read_authority(
                request,
                ScriptPermissionKey::ReadChats,
                "Search selected transcripts",
                input,
            )
            .await?;
        run_search(
            &authority,
            request.index,
            (&self.scope.chats, &self.projector, self.search.clone()),
            input,
            request.signal,
        )
        .await
    }

    async fn read_authority(
        &self,
        request: &ScriptHostRequest<'_>,
        key: impl Into<Option<ScriptPermissionKey>>,
        summary: &str,
        query: &impl serde::Serialize,
    ) -> Result<Authorized, ScriptResultError> {
        let error = || read_failure(request.index, request.budget.deadline());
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
        key: impl Into<Option<ScriptPermissionKey>>,
        summary: &str,
        details: Vec<String>,
        exact_digest: [u8; 32],
    ) -> Result<Authorized, ScriptResultError> {
        self.authorize_workspace_rules(
            request,
            key.into().into_iter().collect(),
            summary,
            details,
            exact_digest,
        )
        .await
    }

    async fn authorize_workspace_rules(
        &self,
        request: &ScriptHostRequest<'_>,
        rules: Vec<ScriptPermissionKey>,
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
            ScriptCall::AnswerPermission(_)
                | ScriptCall::AnswerQuestion(_)
                | ScriptCall::DeleteSchedule(_)
                | ScriptCall::TicketWrite {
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
            rules,
            exact_digest,
            session_scope_digest,
            presentation: ScriptApprovalPresentation {
                workflow: None,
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
            list_executor: self
                .executor_scope(origin)
                .ok_or_else(|| read_error(request.index))?
                .list_executor(&origin.scope.executor_id),
            approvals: self.approvals.clone(),
            operation,
            permit: RefCell::new(Some(permit)),
            proof: RefCell::default(),
            check,
            prior_disclosure: request.prior_disclosure.clone(),
            replaced: request.replaced.clone(),
            deadline: request.budget.deadline(),
        })
    }

    pub(in crate::chat_surface::agent_commands::scripts) async fn legacy_schedule(
        &self,
        request: &ScriptHostRequest<'_>,
        schedule: &ScriptSchedule,
    ) -> Result<
        (
            AgentScheduleOutcome,
            ScriptEffectStatus,
            Option<ScriptDisclosureGuard>,
        ),
        ScriptResultError,
    > {
        let chat = request.invocation.origin.ledger_key.chat_id();
        let rules = workspace_rules(ScriptFunction::CreateSchedule);
        let target = self.schedule_target(request, &rules)?;
        let authority = self
            .authorize_workspace_rules(
                request,
                rules,
                "Schedule a prompt in this chat",
                vec![
                    format!("Chat {chat}"),
                    serde_json::to_string(schedule)
                        .map(approval_preview)
                        .map_err(|_| schedule_error(request.index))?,
                ],
                digest(&(chat, schedule, &target)).map_err(|_| schedule_error(request.index))?,
            )
            .await?;
        let scheduled = schedule::schedule(
            chat,
            schedule.clone(),
            || {
                if !self.schedule_target_current(&target, &authority.operation.rules) {
                    return Err(LockAborted.into());
                }
                authority.admit()
            },
            async |target, guard| self.scheduled.schedule_script_prompt(target, guard).await,
        )
        .await;
        let (outcome, status) = match scheduled {
            Ok(scheduled) => (
                AgentScheduleOutcome::Created {
                    schedule_id: scheduled.schedule_id,
                    next_run_at: scheduled.next_run_at,
                    interval_minutes: scheduled.interval_minutes,
                    end_at_utc: scheduled.end_at,
                    busy_behavior: scheduled.busy,
                },
                ScriptEffectStatus::Accepted,
            ),
            Err(AgentScheduleError::OutcomeUnknown { schedule_id, .. }) => (
                AgentScheduleOutcome::OutcomeUnknown {
                    schedule_id: Some(schedule_id),
                },
                ScriptEffectStatus::Unknown,
            ),
            Err(_) => (
                AgentScheduleOutcome::Failed {
                    reason: AgentScheduleFailureReason::ActionFailed,
                },
                ScriptEffectStatus::Rejected,
            ),
        };
        Ok((outcome, status, authority.proof.take()))
    }

    pub(super) async fn read_ticket(
        &self,
        request: &ScriptHostRequest<'_>,
        payload: &TicketReadPayload,
    ) -> Result<ScriptHostOutcome, ScriptResultError> {
        self.preflight(request, &[ScriptPermissionKey::ReadTickets])?;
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
        let format = match &request.legacy_ticket_identity {
            Some(identity) => tickets::TicketReadFormat::Markup {
                identity: identity.clone(),
            },
            None => tickets::TicketReadFormat::Script,
        };
        let answer = tickets::read(
            service,
            chat,
            payload.clone(),
            format,
            request.signal,
            || authority.admit(),
        )
        .await
        .map_err(|error| ticket_error(request.index, &error));
        if !(request.prior_disclosure)() {
            return Err(policy_error(
                request.index,
                function_name(&request.call),
                ScriptPolicyError::Stale,
            ));
        }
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
        self.preflight(request, &[ScriptPermissionKey::WriteTickets])?;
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
            let signal =
                garcon_interface::abort_signal::AbortSignal::from_token(request.signal.clone());
            Ok(tokio::time::timeout_at(
                request.budget.deadline(),
                garcon_execution::ticket_project::resolve_ticket_project(
                    &self.scope.executors,
                    &origin.scope.executor_id,
                    &source.project_path,
                    &signal,
                ),
            )
            .await??
            .project)
        };
        let project = if infer_project {
            let project = inspected().await;
            self.check_request(request)?;
            Some(project.map_err(|_| ticket_unavailable(request.index))?)
        } else {
            None
        };
        let authority = self
            .authorize_workspace(
                request,
                ScriptPermissionKey::WriteTickets,
                "Change a ticket",
                vec![
                    ticket_change_preview(payload)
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
                idempotency_key: reference.map(str::to_owned),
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

fn read_failure(index: u32, deadline: Instant) -> ScriptResultError {
    if Instant::now() >= deadline {
        workspace_error(
            index,
            "DEADLINE_EXCEEDED",
            "The script operation exceeded its deadline.",
        )
    } else {
        read_error(index)
    }
}

fn read_error(index: u32) -> ScriptResultError {
    workspace_error(
        index,
        "WORKSPACE_READ_REFUSED",
        "The selected workspace read could not be completed.",
    )
}

fn read_domain_error(index: u32, error: &(dyn std::error::Error + 'static)) -> ScriptResultError {
    let (code, message) = match as_domain_error(error).map(|error| error.code) {
        Some(ErrorCode::TRANSCRIPT_SEARCH_DISABLED) => (
            ErrorCode::TRANSCRIPT_SEARCH_DISABLED.as_str(),
            "Transcript search is disabled. Enable the Transcript search setting under Settings > General.",
        ),
        Some(ErrorCode::CLI_SERVICE_BUSY) => (
            ErrorCode::CLI_SERVICE_BUSY.as_str(),
            "Chats changed during the read. Run it again.",
        ),
        Some(ErrorCode::SEARCH_TIMEOUT) => (
            ErrorCode::SEARCH_TIMEOUT.as_str(),
            "Transcript search timed out before coverage could be reported; rerun the search, use a rarer word or phrase, or search single chats.",
        ),
        Some(ErrorCode::SEARCH_INDEX_BUSY) => (
            ErrorCode::SEARCH_INDEX_BUSY.as_str(),
            "Transcript search is busy. Wait briefly, then retry without starting several searches at once.",
        ),
        Some(ErrorCode::SEARCH_INDEX_UNAVAILABLE) => (
            ErrorCode::SEARCH_INDEX_UNAVAILABLE.as_str(),
            "Transcript search is temporarily unavailable. Retry after indexing recovers; if the problem persists, run garcon-cli transcript-search rebuild.",
        ),
        Some(ErrorCode::STALE_TRANSCRIPT_VIEW) => (
            ErrorCode::STALE_TRANSCRIPT_VIEW.as_str(),
            "The transcript view has changed.",
        ),
        Some(ErrorCode::CLI_RESULT_TOO_LARGE) => (
            "RESULT_TOO_LARGE",
            "The workspace read exceeds its result size limit. Lower the call's `limit` for a large page; for search_transcripts, also consider `snippet_limit`, and for byte-paged reads or exports use `limit_bytes`. If one item is too large, skip it, or pass `text_limit` to read_chat to shorten long messages.",
        ),
        Some(ErrorCode::VALIDATION_FAILED) => (
            ErrorCode::VALIDATION_FAILED.as_str(),
            "The workspace read arguments are invalid or too broad.",
        ),
        _ => return read_error(index),
    };
    workspace_error(index, code, message)
}

fn read_outcome(
    index: u32,
    result: ExecutorResult<ScriptCallResult>,
    disclosure: ScriptDisclosureGuard,
) -> ScriptHostOutcome {
    ScriptHostOutcome {
        answer: result.map_err(|error| read_domain_error(index, error.as_ref())),
        disclosure: Some(disclosure),
        after_result: None,
        effect: None,
    }
}
