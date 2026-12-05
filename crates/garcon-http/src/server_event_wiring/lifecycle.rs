use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::{BTreeMap, HashMap},
    rc::Rc,
};

use futures::FutureExt;
use garcon_base::{
    domain_error::DomainErrorKind,
    event_loop::microtask_hop,
    log::{Logger, create_logger},
};
use garcon_chats::{
    chat_activity_outcomes::ActivityOutcomeAttempt,
    store::{ChatRemovalReason, RegistryEvent},
};
use garcon_contract::{
    chat_stop::{ChatStopIntent, ChatStopOutcome},
    error_codes::{ErrorCode, is_error_code},
    executors::effective_executor_id,
    ws_events::{
        AgentRunFailedMessage, AgentRunFinishedMessage, AgentRunFinishedOutcome,
        ChatListInvalidationReason, ChatListRefreshRequestedMessage, ChatOperationalNoticeDetail,
        ChatOperationalNoticeMessage, ChatOperationalNoticeType, ChatProcessingUpdatedMessage,
        ChatProjectPathUpdatedMessage, ChatReadUpdatedV1Message, ChatSessionCreatedMessage,
        ChatSessionDeletedWsMessage, ChatSessionStoppedMessage,
    },
};
use garcon_execution::{
    agent_registry::AgentRegistry,
    chat_execution_coordinator::{
        ChatExecutionCoordinator, ProcessingInvalidation, StopPublication,
    },
    command_ledger::{
        CommandLedger, CommandLedgerChange, CommandLedgerDetail, CommandTerminalStatus,
        InterruptionReason, command_ledger_key,
    },
    control_state::to_client_chat_execution_control_state,
    event_bus::{AgentRunCompletionOutcome, TurnEventMetadata},
    listener_dispatch::ListenerWork,
    turn_finalization_tracker::QueuedTurnFinalizationOutcome,
    turn_identity::{TurnCommandType, TurnIdentity},
    turn_terminal_settlement::{
        AgentTurnSettlementOutcome, TerminalProjection, WorkingDirectorySettlement,
    },
};
use garcon_js::{Clock, Number, to_iso_string};
use serde_json::Value;

use super::{
    ChatExecutionControlUpdatedMessage, ChatId, ExecutorResult, ServerEventWiring, ServerWsMessage,
};
use super::{Subscription, task_queue::Completion};

const TURN_FAILURE_DEDUPE_MS: i64 = 30_000;

#[derive(Default)]
pub(super) struct LifecycleState {
    commands: OnceCell<Rc<CommandLedger>>,
    recent_turn_failures: RefCell<HashMap<String, i64>>,
    direct_processing: Rc<DirectProcessing>,
}

#[derive(Default)]
struct DirectProcessing {
    next: Cell<u64>,
    pending: RefCell<HashMap<ChatId, BTreeMap<u64, bool>>>,
}

impl DirectProcessing {
    fn reserve(self: &Rc<Self>, chat: &ChatId) -> DirectProcessingReceipt {
        let id = self.next.get();
        self.next.set(id + 1);
        self.pending
            .borrow_mut()
            .entry(chat.clone())
            .or_default()
            .insert(id, false);
        DirectProcessingReceipt {
            owner: self.clone(),
            chat: chat.clone(),
            id,
        }
    }

    fn cover_since(&self, chat: &ChatId, start: u64) {
        if let Some(pending) = self.pending.borrow_mut().get_mut(chat) {
            for (_, covered) in pending.range_mut(start..) {
                *covered = true;
            }
        }
    }
}

struct DirectProcessingReceipt {
    owner: Rc<DirectProcessing>,
    chat: ChatId,
    id: u64,
}

impl DirectProcessingReceipt {
    fn is_covered(&self) -> bool {
        self.owner
            .pending
            .borrow()
            .get(&self.chat)
            .and_then(|pending| pending.get(&self.id))
            .copied()
            .unwrap_or(false)
    }
}

impl Drop for DirectProcessingReceipt {
    fn drop(&mut self) {
        let mut by_chat = self.owner.pending.borrow_mut();
        if let Some(pending) = by_chat.get_mut(&self.chat) {
            pending.remove(&self.id);
            if pending.is_empty() {
                by_chat.remove(&self.chat);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TerminalPhaseSource {
    Live,
    InterruptedWhileIdle,
}

enum Terminal {
    Finished(i32, AgentRunCompletionOutcome),
    Failed { message: String, code: String },
}

fn compensated_start(turn: Option<&TurnEventMetadata>) -> bool {
    turn.is_some_and(|turn| turn.terminal_visibility.survives_start_compensation())
}

impl ServerEventWiring {
    pub fn wire_execution(
        self: &Rc<Self>,
        coordinator: &Rc<ChatExecutionCoordinator>,
        agents: &Rc<AgentRegistry>,
        commands: Rc<CommandLedger>,
        clock: Rc<dyn Clock>,
        mark_search_catalog_dirty: Rc<dyn Fn(&str)>,
    ) -> ExecutorResult<Subscription> {
        self.lifecycle
            .commands
            .set(commands.clone())
            .map_err(|_| "Execution events are already wired")?;
        let mut subscriptions = Vec::new();
        let wiring = Rc::downgrade(self);
        let registry = Rc::downgrade(agents);
        subscriptions.push(self.deps.registry.subscribe(Rc::new(move |event| {
            if let RegistryEvent::ChatRemoved(chat, reason) = event
                && let Some(wiring) = wiring.upgrade()
            {
                if let Some(registry) = registry.upgrade() {
                    match reason {
                        ChatRemovalReason::StartCompensation => {
                            registry.events().compensate_start(chat)
                        }
                        ChatRemovalReason::UserDeletion => registry.events().clear_turn(chat),
                    }
                }
                wiring.deps.feeds.delete_chat(chat);
                let receipts = (*reason == ChatRemovalReason::UserDeletion)
                    .then(|| commands.capture_chat_deletion(chat.as_str()));
                let (chat, commands) = (chat.clone(), commands.clone());
                drop(
                    wiring
                        .queue
                        .clone()
                        .schedule(chat.as_str(), "chat removal settlement", {
                            let chat = chat.clone();
                            async move {
                                (wiring.deps.publish)(ServerWsMessage::ChatSessionDeleted(
                                    ChatSessionDeletedWsMessage::new(chat.to_string()),
                                ))?;
                                if let Some(receipts) = receipts {
                                    commands.settle_chat_deletion(receipts)?;
                                }
                                Ok(())
                            }
                        }),
                );
            }
            Ok(())
        })));
        let wiring = Rc::downgrade(self);
        subscriptions.push(self.deps.registry.subscribe(Rc::new({
            let mark_search_catalog_dirty = mark_search_catalog_dirty.clone();
            move |event| {
                let Some(wiring) = wiring.upgrade() else {
                    return Ok(());
                };
                if let RegistryEvent::ChatAdded(chat) = event
                    && wiring.deps.processing.phase(chat.as_str()).is_some()
                {
                    // A first-turn chat reserves execution before its registry entry exists, so
                    // the existence guard drops that reservation's processing broadcast.
                    wiring.schedule_processing(chat);
                }
                if let RegistryEvent::ChatProjectPathUpdated(path) = event {
                    mark_search_catalog_dirty(&path.chat_id);
                    (wiring.deps.publish)(ServerWsMessage::ChatProjectPathUpdated(
                        ChatProjectPathUpdatedMessage::new(
                            path.chat_id.clone(),
                            path.project_path.clone(),
                            path.effective_project_key.clone(),
                            path.previous_project_path.clone(),
                        ),
                    ))?;
                }
                if let RegistryEvent::ChatReadUpdated(chat, last_read_at) = event
                    && let Some(last_read_at) = last_read_at.as_deref()
                {
                    (wiring.deps.publish)(ServerWsMessage::ChatReadUpdatedV1(
                        ChatReadUpdatedV1Message::new(chat.to_string(), last_read_at.to_owned()),
                    ))?;
                }
                Ok(())
            }
        })));
        let wiring = Rc::downgrade(self);
        subscriptions.push(
            coordinator.on_execution_control_updated(move |chat, state| {
                if let Some(wiring) = wiring.upgrade() {
                    (wiring.deps.publish_execution_control)(
                        ChatExecutionControlUpdatedMessage::new(
                            chat.into(),
                            Box::new(to_client_chat_execution_control_state(state)),
                        ),
                    )?;
                }
                Ok(())
            }),
        );
        let wiring = Rc::downgrade(self);
        subscriptions.push(coordinator.on_processing_invalidated(move |chat, cause| {
            if let Some(wiring) = wiring.upgrade() {
                let id = chat_id(chat)?;
                match cause {
                    ProcessingInvalidation::DirectTurnReserved => wiring
                        .schedule_processing_with_receipt(
                            &id,
                            Some(wiring.lifecycle.direct_processing.reserve(&id)),
                        ),
                    ProcessingInvalidation::TerminalReleased
                    | ProcessingInvalidation::StateChanged => {
                        wiring.schedule_processing(&id);
                    }
                }
            }
            Ok(())
        }));
        let wiring = Rc::downgrade(self);
        subscriptions.push(coordinator.on_turn_started(move |chat, run| {
            if let Some(wiring) = wiring.upgrade() {
                wiring.deps.metadata.begin_run_attempt(&chat_id(chat)?, run);
            }
            Ok(())
        }));
        let wiring = Rc::downgrade(self);
        subscriptions.push(coordinator.on_input_accepted(move |chat, run| {
            if let Some(wiring) = wiring.upgrade() {
                let id = chat_id(chat)?;
                wiring.deps.metadata.clear_run_outcome(&id, run);
                // Direct admission schedules this before launch, even when
                // fanout delays the task until after a rejected launch.
                let phase = run.and_then(|_| wiring.deps.processing.phase(&id));
                drop(wiring.queue.clone().schedule(
                    chat,
                    "accepted input activity publication",
                    async move {
                        if let Some(phase) = phase {
                            wiring.publish_activity_at(&id, Some(phase))
                        } else {
                            wiring.publish_activity(&id)
                        }
                    },
                ));
            }
            Ok(())
        }));
        let wiring = Rc::downgrade(self);
        subscriptions.push(
            coordinator.on_session_stopped(move |chat, outcome, intent, turn| {
                if let Some(wiring) = wiring.upgrade() {
                    wiring.session_stopped(chat_id(chat)?, outcome, intent, turn);
                }
                Ok(())
            }),
        );
        let wiring = Rc::downgrade(self);
        subscriptions.push(
            coordinator.on_stop_at_marker(move |chat, intent, turn, pending| {
                if let Some(wiring) = wiring.upgrade() {
                    wiring.position_stop(chat_id(chat)?, intent, turn, pending);
                }
                Ok(())
            }),
        );
        let wiring = Rc::downgrade(self);
        let failure_clock = clock.clone();
        subscriptions.push(coordinator.on_turn_failed(move |chat, message, opts| {
            if let Some(wiring) = wiring.upgrade() {
                wiring.queue_failure(
                    chat_id(chat)?,
                    message.into(),
                    TurnEventMetadata {
                        turn_id: opts.turn_id.clone(),
                        client_request_id: opts.client_request_id.clone(),
                        command_type: opts.command_type,
                        ..Default::default()
                    },
                    failure_clock.clone(),
                );
            }
            Ok(())
        }));
        let wiring = Rc::downgrade(self);
        let notice_clock = clock.clone();
        subscriptions.push(coordinator.on_project_unavailable(move |chat, error| {
            if let Some(wiring) = wiring.upgrade()
                && let DomainErrorKind::ProjectUnavailable {
                    project_path,
                    reason,
                } = &error.kind
            {
                let id = chat_id(chat)?;
                let message = error.message.clone();
                let detail = ChatOperationalNoticeDetail::ProjectUnavailable {
                    project_path: project_path.clone(),
                    reason: *reason,
                };
                let clock = notice_clock.clone();
                drop(wiring.queue.clone().schedule(
                    chat,
                    "project unavailable notice",
                    async move {
                        wiring.notify_operational_notice(
                            &id,
                            ChatOperationalNoticeType::Warning,
                            message,
                            Some(detail),
                            clock.as_ref(),
                        )
                    },
                ));
            }
            Ok(())
        }));
        let wiring = Rc::downgrade(self);
        let registry = Rc::downgrade(agents);
        subscriptions.push(coordinator.on_turn_settled(move |chat, turn| {
            if let Some(wiring) = wiring.upgrade()
                && !wiring.deps.registry.has_chat(chat)
            {
                wiring.deps.metadata.delete_chat_activity(&chat_id(chat)?);
            }
            if let Some(agents) = registry.upgrade() {
                agents.events().settle_turn(
                    chat,
                    &TurnEventMetadata {
                        turn_id: turn.turn_id.clone(),
                        client_request_id: turn.client_request_id.clone(),
                        ..Default::default()
                    },
                );
            }
            Ok(())
        }));

        let agents = agents.events();
        let execution = Rc::downgrade(coordinator);
        subscriptions.push(agents.on_run_steerable(Rc::new(move |chat| {
            ListenerWork::Synchronous(
                execution
                    .upgrade()
                    .map_or(Ok(()), |execution| execution.retry_queued_steers(chat)),
            )
        })));
        let wiring = Rc::downgrade(self);
        subscriptions.push(agents.on_session_created(Rc::new(move |chat| {
            let Some(wiring) = wiring
                .upgrade()
                .filter(|wiring| wiring.deps.registry.has_chat(chat))
            else {
                return ListenerWork::Synchronous(Ok(()));
            };
            let id = chat.to_owned();
            let mark_search_catalog_dirty = mark_search_catalog_dirty.clone();
            let task = wiring
                .queue
                .clone()
                .schedule(chat, "session publication", async move {
                    mark_search_catalog_dirty(&id);
                    (wiring.deps.publish)(ServerWsMessage::ChatSessionCreated(
                        ChatSessionCreatedMessage::new(id),
                    ))
                });
            ListenerWork::Pending(
                async move {
                    task.await;
                    Ok(())
                }
                .boxed_local(),
            )
        })));
        let wiring = Rc::downgrade(self);
        let execution = Rc::downgrade(coordinator);
        let finish_clock = clock.clone();
        subscriptions.push(
            agents.on_finished(Rc::new(move |chat, exit_code, turn, outcome| {
                let (Some(wiring), Some(execution)) = (wiring.upgrade(), execution.upgrade())
                else {
                    return ListenerWork::Synchronous(Ok(()));
                };
                wiring.agent_terminal(
                    execution,
                    chat,
                    turn,
                    Terminal::Finished(exit_code, outcome),
                    finish_clock.clone(),
                )
            })),
        );
        let wiring = Rc::downgrade(self);
        let execution = Rc::downgrade(coordinator);
        subscriptions.push(agents.on_failed(Rc::new(move |chat, message, code, turn| {
            let (Some(wiring), Some(execution)) = (wiring.upgrade(), execution.upgrade()) else {
                return ListenerWork::Synchronous(Ok(()));
            };
            wiring.agent_terminal(
                execution,
                chat,
                turn,
                Terminal::Failed {
                    message: message.into(),
                    code: code.into(),
                },
                clock.clone(),
            )
        })));
        Ok(Subscription::new(move || drop(subscriptions)))
    }

    pub fn notify_chat_settings_updated(
        self: &Rc<Self>,
        chat_id: &ChatId,
        mark_search_catalog_dirty: Rc<dyn Fn(&str)>,
    ) {
        self.schedule_execution_catalog_invalidation(
            chat_id,
            "chat settings invalidation",
            ChatListInvalidationReason::ExecutionSettingsUpdated,
            mark_search_catalog_dirty,
        );
    }

    pub fn notify_agent_handoff(
        self: &Rc<Self>,
        chat_id: &ChatId,
        mark_search_catalog_dirty: Rc<dyn Fn(&str)>,
    ) {
        self.schedule_execution_catalog_invalidation(
            chat_id,
            "agent handoff invalidation",
            ChatListInvalidationReason::AgentHandoff,
            mark_search_catalog_dirty,
        );
    }

    fn schedule_execution_catalog_invalidation(
        self: &Rc<Self>,
        chat_id: &ChatId,
        activity: &'static str,
        reason: ChatListInvalidationReason,
        mark_search_catalog_dirty: Rc<dyn Fn(&str)>,
    ) {
        let wiring = self.clone();
        let chat = chat_id.clone();
        drop(self.queue.clone().schedule(chat_id, activity, async move {
            if wiring.deps.registry.has_chat(&chat) {
                mark_search_catalog_dirty(&chat);
                (wiring.deps.publish)(ServerWsMessage::ChatListRefreshRequested(
                    ChatListRefreshRequestedMessage::new(reason, Some(chat.to_string())),
                ))?;
            }
            Ok(())
        }));
    }

    pub fn notify_operational_notice(
        &self,
        chat_id: &ChatId,
        notice_type: ChatOperationalNoticeType,
        content: String,
        detail: Option<ChatOperationalNoticeDetail>,
        clock: &dyn Clock,
    ) -> ExecutorResult<()> {
        if !self.deps.registry.has_chat(chat_id) {
            return Ok(());
        }
        (self.deps.publish)(ServerWsMessage::ChatOperationalNotice(
            ChatOperationalNoticeMessage::new(
                chat_id.to_string(),
                notice_type,
                content,
                to_iso_string(clock.now_ms())?,
                detail,
            ),
        ))
    }

    pub fn executor_processing_invalidated(self: &Rc<Self>, executor_id: &str) {
        for chat in self.deps.processing.snapshot() {
            let entry = self.deps.registry.get_chat(&chat.chat_id);
            if effective_executor_id(
                entry
                    .as_ref()
                    .and_then(|entry| entry.executor_id.as_deref()),
            ) == executor_id
                && let Ok(chat_id) = chat_id(&chat.chat_id)
            {
                self.schedule_processing(&chat_id);
            }
        }
    }

    fn schedule_processing(self: &Rc<Self>, chat_id: &ChatId) {
        self.schedule_processing_with_receipt(chat_id, None);
    }

    fn schedule_processing_with_receipt(
        self: &Rc<Self>,
        chat_id: &ChatId,
        direct: Option<DirectProcessingReceipt>,
    ) {
        if !self.deps.registry.has_chat(chat_id) {
            return;
        }
        let phase = self.deps.processing.phase(chat_id);
        let id = chat_id.clone();
        let wiring = self.clone();
        drop(
            self.schedule_after_prior_commits(chat_id, "processing broadcast", async move {
                if direct.as_ref().is_none_or(|receipt| !receipt.is_covered())
                    && wiring.deps.registry.has_chat(&id)
                {
                    wiring.publish_processing(&id, phase)?;
                }
                Ok(())
            }),
        );
    }

    fn publish_processing(
        &self,
        chat_id: &ChatId,
        phase: Option<super::ChatProcessingPhase>,
    ) -> ExecutorResult<()> {
        (self.deps.publish)(ServerWsMessage::ChatProcessingUpdated(
            ChatProcessingUpdatedMessage::new(chat_id.to_string(), phase),
        ))?;
        self.publish_activity_at(chat_id, phase)
    }

    fn session_stopped(
        self: &Rc<Self>,
        chat_id: ChatId,
        outcome: ChatStopOutcome,
        intent: ChatStopIntent,
        turn: Option<&TurnIdentity>,
    ) {
        create_logger("server").info(&format!(
            "queue: Stop resolved ({chat_id}, {intent:?}, {outcome:?}, {:?})",
            self.deps.processing.phase(&chat_id)
        ));
        let already_idle = outcome == ChatStopOutcome::AlreadyIdle;
        if already_idle {
            self.schedule_processing(&chat_id);
        }
        let turn_id = turn
            .and_then(|turn| turn.turn_id.clone())
            .filter(|id| !id.is_empty());
        let id = chat_id.clone();
        let wiring = self.clone();
        drop(self.schedule_after_prior_commits(
            &chat_id,
            "session-stopped broadcast",
            async move { wiring.publish_stopped(&id, outcome, intent, turn_id).await },
        ));
        if !already_idle {
            self.schedule_processing(&chat_id);
        }
    }

    fn position_stop(
        self: &Rc<Self>,
        chat_id: ChatId,
        intent: ChatStopIntent,
        turn: Option<&TurnIdentity>,
        pending: StopPublication,
    ) {
        let turn_id = turn
            .and_then(|turn| turn.turn_id.clone())
            .filter(|id| !id.is_empty());
        let id = chat_id.clone();
        let wiring = self.clone();
        drop(self.schedule_after_prior_commits(
            &chat_id,
            "session-stopped broadcast",
            async move {
                let outcome = pending.await;
                let publish_processing = || {
                    if wiring.deps.registry.has_chat(&id) {
                        wiring.publish_processing(&id, wiring.deps.processing.phase(&id))?;
                    }
                    Ok::<(), Box<dyn std::error::Error>>(())
                };
                if outcome == ChatStopOutcome::AlreadyIdle {
                    publish_processing()?;
                }
                wiring
                    .publish_stopped(&id, outcome, intent, turn_id)
                    .await?;
                if outcome != ChatStopOutcome::AlreadyIdle {
                    publish_processing()?;
                }
                Ok(())
            },
        ));
    }

    async fn publish_stopped(
        &self,
        id: &ChatId,
        outcome: ChatStopOutcome,
        intent: ChatStopIntent,
        turn_id: Option<String>,
    ) -> ExecutorResult<()> {
        if outcome == ChatStopOutcome::InterruptRequested
            && let Some(turn_id) = turn_id
        {
            let reason = if intent == ChatStopIntent::ChatDeletion {
                InterruptionReason::ChatDeleted
            } else {
                InterruptionReason::UserStop
            };
            self.command_ledger()?
                .mark_interrupted_without_run_terminal(id, &turn_id, reason)
                .await?;
        }
        if self.deps.registry.has_chat(id) {
            (self.deps.publish)(ServerWsMessage::ChatSessionStopped(
                ChatSessionStoppedMessage::new(id.to_string(), outcome, intent),
            ))?;
        }
        Ok(())
    }

    fn queue_failure(
        self: &Rc<Self>,
        chat_id: ChatId,
        message: String,
        turn: TurnEventMetadata,
        clock: Rc<dyn Clock>,
    ) {
        let failed_attempt = self
            .deps
            .metadata
            .capture_failure_attempt(&chat_id, turn.turn_id.as_deref());
        let wiring = self.clone();
        let id = chat_id.clone();
        drop(self.schedule_after_prior_commits(
            &chat_id,
            "queued turn failure handling",
            async move {
                wiring.publish_processing(&id, wiring.deps.processing.phase(&id))?;
                wiring
                    .handle_failure(
                        &id,
                        &message,
                        None,
                        Some(&turn),
                        failed_attempt.as_ref(),
                        clock.as_ref(),
                        true,
                    )
                    .await
            },
        ));
    }

    fn agent_terminal(
        self: &Rc<Self>,
        coordinator: Rc<ChatExecutionCoordinator>,
        chat: &str,
        turn: Option<&TurnEventMetadata>,
        terminal: Terminal,
        clock: Rc<dyn Clock>,
    ) -> ListenerWork<'static> {
        if !self.deps.registry.has_chat(chat) && !compensated_start(turn) {
            return ListenerWork::Synchronous(Ok(()));
        }
        let chat_id = match chat_id(chat) {
            Ok(id) => id,
            Err(error) => return ListenerWork::Synchronous(Err(error.into())),
        };
        let queued_finalization = coordinator
            .get_queued_turn_finalization(chat, turn.and_then(|turn| turn.turn_id.as_deref()));
        let mut failed_attempt = self
            .deps
            .metadata
            .capture_failure_attempt(&chat_id, turn.and_then(|turn| turn.turn_id.as_deref()));
        let wiring = self.clone();
        // Keep an already-idle interrupted turn separate from a successor's activation.
        let phase_source = if matches!(
            terminal,
            Terminal::Finished(_, AgentRunCompletionOutcome::Interrupted)
        ) && self.deps.processing.phase(&chat_id).is_none()
        {
            TerminalPhaseSource::InterruptedWhileIdle
        } else {
            TerminalPhaseSource::Live
        };
        let projection = TerminalProjection::new(chat_id, turn.cloned());
        let continuation = coordinator.capture_terminal_return(&projection);
        let deferred_terminal = Rc::new(RefCell::new(None));
        let deferred = deferred_terminal.clone();
        let task = self
            .queue
            .schedule(chat, "agent turn terminal", async move {
                let chat_id = projection.chat_id();
                let turn = projection.turn();
                let mut released = false;
                let mut continuation = continuation;
                let was_finished = matches!(terminal, Terminal::Finished(..));
                let result = async {
                    if compensated_start(turn)
                        || !wiring.deps.registry.has_chat(chat_id)
                        || (match queued_finalization {
                            Some(finalization) => {
                                finalization.wait().await
                                    != QueuedTurnFinalizationOutcome::Committed
                            }
                            None => false,
                        })
                        || compensated_start(turn)
                    {
                        return Ok(());
                    }
                    let outcome = match &terminal {
                        Terminal::Finished(..) => AgentTurnSettlementOutcome::Finished,
                        Terminal::Failed { .. } => AgentTurnSettlementOutcome::Failed,
                    };
                    let settlement = wiring
                        .release_ownership(
                            &coordinator,
                            &projection,
                            outcome,
                            phase_source,
                            continuation.take(),
                        )
                        .await;
                    if compensated_start(turn) {
                        return Ok(());
                    }
                    let settlement = settlement?;
                    released = true;
                    match (&terminal, settlement) {
                        (terminal, WorkingDirectorySettlement::Failed { message }) => {
                            let (message, code) = match terminal {
                                Terminal::Finished(..) => (
                                    message,
                                    ErrorCode::PROJECT_PATH_DESTINATION_REJECTED.as_str().into(),
                                ),
                                Terminal::Failed {
                                    message: original,
                                    code,
                                } => (format!("{original}\n{message}"), code.clone()),
                            };
                            *deferred.borrow_mut() = Some(wiring.defer_settlement_failure(
                                chat_id.clone(),
                                message,
                                code,
                                turn.cloned(),
                                failed_attempt.take(),
                                clock.clone(),
                            ));
                        }
                        (
                            Terminal::Finished(exit_code, outcome),
                            WorkingDirectorySettlement::Settled,
                        ) => {
                            wiring
                                .handle_finish(chat_id, *exit_code, *outcome, turn)
                                .await?;
                        }
                        (
                            Terminal::Failed { message, code },
                            WorkingDirectorySettlement::Settled,
                        ) => {
                            wiring
                                .handle_failure(
                                    chat_id,
                                    message,
                                    Some(code),
                                    turn,
                                    failed_attempt.as_ref(),
                                    clock.as_ref(),
                                    false,
                                )
                                .await?;
                        }
                    }
                    Ok(())
                }
                .await;
                if !released && !compensated_start(turn) {
                    let settlement = wiring
                        .release_ownership(
                            &coordinator,
                            &projection,
                            AgentTurnSettlementOutcome::Failed,
                            phase_source,
                            continuation.take(),
                        )
                        .await;
                    if !compensated_start(turn)
                        && let WorkingDirectorySettlement::Failed { message } = settlement?
                        && was_finished
                    {
                        *deferred.borrow_mut() = Some(wiring.defer_settlement_failure(
                            chat_id.clone(),
                            message,
                            ErrorCode::PROJECT_PATH_DESTINATION_REJECTED.as_str().into(),
                            turn.cloned(),
                            failed_attempt,
                            clock.clone(),
                        ));
                    }
                }
                if compensated_start(turn) {
                    if !released {
                        // Deletion may be queued behind this task. Publish after it
                        // without waiting on our own tail.
                        let terminal_wiring = wiring.clone();
                        let chat_id = chat_id.clone();
                        let turn = turn.cloned();
                        *deferred.borrow_mut() = Some(wiring.queue.schedule(
                            &chat_id.clone(),
                            "compensated start terminal",
                            async move {
                                terminal_wiring
                                    .publish_compensated_terminal(
                                        &chat_id,
                                        terminal,
                                        turn.as_ref(),
                                        clock.as_ref(),
                                    )
                                    .await
                            },
                        ));
                    }
                    return result;
                }
                let chat_id = chat_id.clone();
                tokio::task::spawn_local(async move {
                    if let Err(error) = coordinator.check_chat_idle(&chat_id).await {
                        create_logger("server")
                            .warn(&format!("queue: checkChatIdle error: {error}"));
                    }
                });
                result
            });
        ListenerWork::Pending(
            async move {
                task.await;
                // A derived terminal can wait on commit fanout or deletion,
                // both of which may be queued behind the initial terminal task.
                let publication = deferred_terminal.borrow_mut().take();
                if let Some(publication) = publication {
                    publication.await;
                }
                Ok(())
            }
            .boxed_local(),
        )
    }

    async fn publish_compensated_terminal(
        &self,
        chat_id: &ChatId,
        terminal: Terminal,
        turn: Option<&TurnEventMetadata>,
        clock: &dyn Clock,
    ) -> ExecutorResult<()> {
        // A replacement with the same ID owns its own processing and activity.
        if !self.deps.registry.has_chat(chat_id) {
            self.publish_processing(chat_id, None)?;
        }
        match terminal {
            Terminal::Finished(exit_code, outcome) => {
                self.handle_finish(chat_id, exit_code, outcome, turn).await
            }
            Terminal::Failed { message, code } => {
                self.handle_failure(chat_id, &message, Some(&code), turn, None, clock, false)
                    .await
            }
        }
    }

    async fn release_ownership(
        self: &Rc<Self>,
        coordinator: &ChatExecutionCoordinator,
        projection: &TerminalProjection,
        outcome: AgentTurnSettlementOutcome,
        phase_source: TerminalPhaseSource,
        continuation: Option<garcon_execution::chat_owner::TerminalReturn>,
    ) -> ExecutorResult<WorkingDirectorySettlement> {
        let chat_id = projection.chat_id();
        let direct = &self.lifecycle.direct_processing;
        let start = direct.next.get();
        let result = coordinator
            .settle_projected_terminal_with_return(projection, outcome, continuation)
            .await;
        // The original awaits terminal settlement before projecting the phase,
        // allowing a control turn waiting on retirement to reserve first.
        microtask_hop().await;
        let result = result?;
        if !compensated_start(projection.turn()) && self.deps.registry.has_chat(chat_id) {
            // A live terminal covers receipts only when it takes over phase publication.
            if phase_source == TerminalPhaseSource::Live {
                direct.cover_since(chat_id, start);
            }
            if matches!(result, WorkingDirectorySettlement::Failed { .. }) {
                self.schedule_processing(chat_id);
            } else {
                let phase = match phase_source {
                    TerminalPhaseSource::Live => self.deps.processing.phase(chat_id),
                    TerminalPhaseSource::InterruptedWhileIdle => None,
                };
                self.publish_processing(chat_id, phase)?;
            }
        }
        Ok(result)
    }

    fn defer_settlement_failure(
        self: &Rc<Self>,
        chat_id: ChatId,
        message: String,
        code: String,
        turn: Option<TurnEventMetadata>,
        failed_attempt: Option<ActivityOutcomeAttempt>,
        clock: Rc<dyn Clock>,
    ) -> Completion {
        let wiring = self.clone();
        self.schedule_after_prior_commits(&chat_id.clone(), "settlement failure", async move {
            wiring
                .handle_failure(
                    &chat_id,
                    &message,
                    Some(&code),
                    turn.as_ref(),
                    failed_attempt.as_ref(),
                    clock.as_ref(),
                    false,
                )
                .await
        })
    }

    async fn handle_finish(
        &self,
        chat_id: &ChatId,
        exit_code: i32,
        outcome: AgentRunCompletionOutcome,
        turn: Option<&TurnEventMetadata>,
    ) -> ExecutorResult<()> {
        self.settle_command(chat_id, turn, CommandTerminalStatus::Finished, None)
            .await?;
        if !self.deps.registry.has_chat(chat_id) && !compensated_start(turn) {
            return Ok(());
        }
        let (outcome, interruption) = match outcome {
            AgentRunCompletionOutcome::Finished => (AgentRunFinishedOutcome::Finished, None),
            AgentRunCompletionOutcome::Interrupted => (
                AgentRunFinishedOutcome::Interrupted,
                Some(InterruptionReason::UserStop),
            ),
        };
        (self.deps.publish)(ServerWsMessage::AgentRunFinished(
            AgentRunFinishedMessage::new(
                chat_id.to_string(),
                Some(Number(f64::from(exit_code))),
                turn.and_then(|turn| turn.turn_id.clone()),
                turn.and_then(|turn| turn.client_request_id.clone()),
                turn.and_then(|turn| turn.upstream_request_id.clone()),
                Some(outcome),
            ),
        ))?;
        self.mark_public_terminal(chat_id, turn, interruption)
            .await?;
        microtask_hop().await;
        Ok(())
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the failure includes the captured metadata attempt and source"
    )]
    async fn handle_failure(
        &self,
        chat_id: &ChatId,
        message: &str,
        code: Option<&str>,
        turn: Option<&TurnEventMetadata>,
        failed_attempt: Option<&ActivityOutcomeAttempt>,
        clock: &dyn Clock,
        from_queue: bool,
    ) -> ExecutorResult<()> {
        let publish_without_chat = || from_queue || compensated_start(turn);
        if (!publish_without_chat() && !self.deps.registry.has_chat(chat_id))
            || !self
                .lifecycle
                .mark_turn_failure(chat_id, turn, clock.now_ms())
        {
            return Ok(());
        }
        let code = code
            .and_then(|code| is_error_code(&Value::String(code.into())))
            .unwrap_or(ErrorCode::INTERNAL_ERROR);
        self.settle_command(
            chat_id,
            turn,
            CommandTerminalStatus::Failed,
            Some((message, code)),
        )
        .await?;
        if publish_without_chat() || self.deps.registry.has_chat(chat_id) {
            if self.deps.processing.phase(chat_id).is_none()
                && self.deps.metadata.record_failed_attempt(failed_attempt)
            {
                self.publish_activity(chat_id)?;
            }
            (self.deps.publish)(ServerWsMessage::AgentRunFailed(AgentRunFailedMessage::new(
                chat_id.to_string(),
                message.into(),
                turn.and_then(|turn| turn.turn_id.clone()),
                turn.and_then(|turn| turn.client_request_id.clone()),
                turn.and_then(|turn| turn.upstream_request_id.clone()),
            )))?;
        }
        self.mark_public_terminal(chat_id, turn, None).await?;
        microtask_hop().await;
        Ok(())
    }

    async fn settle_command(
        &self,
        chat_id: &ChatId,
        turn: Option<&TurnEventMetadata>,
        status: CommandTerminalStatus,
        error: Option<(&str, ErrorCode)>,
    ) -> ExecutorResult<()> {
        if let Some(turn) = turn
            && let (Some(command_type), Some(request_id)) = (
                turn.command_type,
                turn.client_request_id
                    .as_deref()
                    .filter(|id| !id.is_empty()),
            )
        {
            let command_type = match command_type {
                TurnCommandType::ChatStart => "chat-start",
                TurnCommandType::AgentRun => "agent-run",
                TurnCommandType::ForkRun => "fork-run",
                TurnCommandType::AgentCompact => "agent-compact",
            };
            let patch = error
                .filter(|(message, _)| !message.is_empty())
                .into_iter()
                .flat_map(|(message, code)| {
                    [
                        CommandLedgerChange::Detail(CommandLedgerDetail::Error(Some(
                            message.into(),
                        ))),
                        CommandLedgerChange::Detail(CommandLedgerDetail::ErrorCode(Some(
                            code.as_str().into(),
                        ))),
                    ]
                });
            self.command_ledger()?
                .settle_terminal(
                    &command_ledger_key(command_type, chat_id, request_id),
                    status,
                    patch,
                )
                .await?;
        }
        Ok(())
    }

    async fn mark_public_terminal(
        &self,
        chat_id: &ChatId,
        turn: Option<&TurnEventMetadata>,
        interruption: Option<InterruptionReason>,
    ) -> ExecutorResult<()> {
        if let Some(turn_id) = turn
            .and_then(|turn| turn.turn_id.as_deref())
            .filter(|id| !id.is_empty())
        {
            self.command_ledger()?
                .mark_public_terminal(chat_id, turn_id, interruption)
                .await?;
            // Wake the receipt observer before the per-chat terminal task
            // completes and releases the following processing publication.
            microtask_hop().await;
        }
        Ok(())
    }

    fn command_ledger(&self) -> ExecutorResult<&CommandLedger> {
        self.lifecycle
            .commands
            .get()
            .map(Rc::as_ref)
            .ok_or_else(|| "Execution events are not wired".into())
    }
}

fn chat_id(chat: &str) -> Result<ChatId, garcon_contract::chat_id::InvalidChatIdError> {
    ChatId::parse_str(chat)
}

impl LifecycleState {
    fn mark_turn_failure(&self, chat: &ChatId, turn: Option<&TurnEventMetadata>, now: i64) -> bool {
        let Some(identity) = turn
            .and_then(|turn| turn.turn_id.as_ref().or(turn.client_request_id.as_ref()))
            .filter(|id| !id.is_empty())
        else {
            return true;
        };
        let mut failures = self.recent_turn_failures.borrow_mut();
        failures.retain(|_, at| *at >= now.saturating_sub(TURN_FAILURE_DEDUPE_MS));
        let key = format!("{chat}:{identity}");
        if let std::collections::hash_map::Entry::Vacant(entry) = failures.entry(key) {
            entry.insert(now);
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests;
