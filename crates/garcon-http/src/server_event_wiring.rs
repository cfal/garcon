//! Transcript publication and ordered browser events from `server-event-wiring.ts`.

mod lifecycle;
mod task_queue;

use std::{cell::RefCell, collections::HashMap, future::Future, rc::Rc};

use futures::future::{FutureExt, LocalBoxFuture};
use garcon_base::{event_loop_stalls::ActivityTracker, subscription::Subscription};
use garcon_chats::{
    chat_activity_status::project_chat_activity_status,
    chat_message_reader::ResendCandidates,
    chat_processing_activity::ChatProcessingActivity,
    chat_transient_feed::{ChatTransientFeedStore, PermissionActionability, PermissionControl},
    metadata_store::MetadataIndex,
    store::{ChatRegistry, ChatRemovalReason},
};
use garcon_contract::{
    chat_activity::ChatRunOutcome,
    chat_id::ChatId,
    chat_transient_feed::ChatTransientFeedMutation,
    chat_types::{ChatMessage, ChatProcessingPhase},
    chat_view::ResendCandidate,
    ws_events::{
        ChatActivityUpdatedMessage, ChatExecutionControlUpdatedMessage, ChatListInvalidationReason,
        ChatListRefreshRequestedMessage, ChatMessagesMessage, ChatPreamblesInvalidatedMessage,
        ChatTranscriptReplacedMessage, ChatTransientFeedMutationMessage, ServerWsMessage,
    },
};
use garcon_execution::{
    agent_registry::AgentRegistry, control_projection::ClientChatExecutionControlState,
    listener_dispatch::ListenerWork,
};
use garcon_interface::resources::ExecutorResult;
use garcon_ledger::{
    contracts::{
        LedgerNoticeDetail, LedgerRow, LedgerRowData, RunOutcome, TranscriptViewId,
        is_conversational_ledger_row,
    },
    presentation::{ledger_row_to_message, ledger_rows_to_transcript_messages},
    service::{
        PermissionActionability as LedgerPermissionActionability, RetiredPermissionControl,
        TranscriptCommitEvent, TranscriptLedgerService,
    },
    store::{LedgerAdmissionError, LedgerKey, TranscriptWatermark},
};
use tokio::sync::oneshot;

use task_queue::{ChatTaskQueue, Completion};

pub type ChatEventPublisher = dyn Fn(ServerWsMessage) -> ExecutorResult<()>;
pub type ChatExecutionControlPublisher = dyn Fn(
    ChatExecutionControlUpdatedMessage<ClientChatExecutionControlState>,
) -> ExecutorResult<()>;
pub type ReplaceChatMetadata =
    dyn Fn(ChatId, String) -> LocalBoxFuture<'static, ExecutorResult<()>>;
pub type QueuedResendCandidates =
    dyn Fn(&str, &TranscriptWatermark) -> ExecutorResult<Vec<ResendCandidate>>;

pub struct ServerEventWiringDeps {
    pub registry: Rc<ChatRegistry>,
    pub ledger: Rc<TranscriptLedgerService>,
    pub metadata: Rc<MetadataIndex>,
    pub processing: Rc<ChatProcessingActivity>,
    pub feeds: Rc<ChatTransientFeedStore>,
    pub activities: Rc<ActivityTracker>,
    pub replace_metadata: Rc<ReplaceChatMetadata>,
    pub resend_candidates: Rc<ResendCandidates>,
    pub queued_resend_candidates: Rc<QueuedResendCandidates>,
    /// Reports whether the chat's resend lookups read its ledger. It is false
    /// only when both return no candidate without reading storage.
    pub needs_resend_candidates: Rc<dyn Fn(&ChatId) -> bool>,
    pub publish: Rc<ChatEventPublisher>,
    pub publish_execution_control: Rc<ChatExecutionControlPublisher>,
}

pub struct ServerEventWiring {
    deps: ServerEventWiringDeps,
    queue: Rc<ChatTaskQueue>,
    lifecycle: lifecycle::LifecycleState,
    reload_replies: RefCell<HashMap<(String, TranscriptViewId), oneshot::Receiver<()>>>,
}

impl ServerEventWiring {
    pub fn new(deps: ServerEventWiringDeps) -> Rc<Self> {
        let queue = ChatTaskQueue::new(deps.activities.clone());
        Rc::new(Self {
            deps,
            queue,
            lifecycle: lifecycle::LifecycleState::default(),
            reload_replies: RefCell::default(),
        })
    }

    pub fn wire_transcript(self: &Rc<Self>, agents: &AgentRegistry) -> Subscription {
        let ledger = &self.deps.ledger;
        let events = Rc::downgrade(self);
        let transcript = agents.subscribe_transcript_commits(Rc::new(move |event| {
            ListenerWork::Synchronous(
                events
                    .upgrade()
                    .map_or(Ok(()), |events| events.on_commit(event)),
            )
        }));
        let events = Rc::downgrade(self);
        let off_retired = ledger.subscribe_permission_retired(Rc::new(move |control| {
            events.upgrade().map_or(Ok(()), |events| {
                events.retire_permission(&permission_control(control))
            })
        }));
        let events = Rc::downgrade(self);
        let off_actionability =
            ledger.subscribe_permission_actionability_changed(Rc::new(move |change| {
                events.upgrade().map_or(Ok(()), |events| {
                    events.permission_actionability_changed(
                        &permission_control(&change.control),
                        match change.actionability {
                            LedgerPermissionActionability::Claimed => {
                                PermissionActionability::Claimed
                            }
                            LedgerPermissionActionability::Actionable => {
                                PermissionActionability::Actionable
                            }
                        },
                    )
                })
            }));
        Subscription::new(move || {
            drop(off_actionability);
            drop(off_retired);
            drop(transcript);
        })
    }

    pub fn schedule_chat_event(
        self: &Rc<Self>,
        chat_id: &ChatId,
        activity: &'static str,
        event: ServerWsMessage,
    ) {
        let wiring = Rc::clone(self);
        let chat = chat_id.clone();
        drop(self.queue.schedule(chat_id, activity, async move {
            if wiring.deps.registry.has_chat(&chat) {
                (wiring.deps.publish)(event)?;
            }
            Ok(())
        }));
    }

    pub fn notify_chat_preambles_invalidated(self: &Rc<Self>, chat_id: &ChatId, revision: u64) {
        if !self.deps.registry.has_chat(chat_id) {
            return;
        }
        self.schedule_chat_event(
            chat_id,
            "chat preambles invalidation",
            ServerWsMessage::ChatPreamblesInvalidated(ChatPreamblesInvalidatedMessage::new(
                chat_id.to_string(),
                revision,
            )),
        );
    }

    pub fn retire_permission(
        self: &Rc<Self>,
        control: &PermissionControl<'_>,
    ) -> ExecutorResult<()> {
        if let Some(mutation) = self.deps.feeds.retire_permission(control) {
            let chat_id = ChatId::parse_str(&mutation.chat_id)?;
            self.schedule_transient_mutation(chat_id, mutation);
        }
        Ok(())
    }

    pub fn permission_actionability_changed(
        self: &Rc<Self>,
        control: &PermissionControl<'_>,
        actionability: PermissionActionability,
    ) -> ExecutorResult<()> {
        if self
            .deps
            .feeds
            .apply_permission_actionability(control, actionability)
        {
            let chat_id = ChatId::parse_str(control.chat_id)?;
            let wiring = Rc::clone(self);
            drop(self.queue.schedule(
                chat_id.as_str(),
                "permission actionability activity publication",
                {
                    let chat = chat_id.clone();
                    async move { wiring.publish_activity(&chat) }
                },
            ));
        }
        Ok(())
    }

    pub async fn wait_for_idle(&self) -> ExecutorResult<()> {
        self.queue.wait_for_idle().await
    }

    #[cfg(feature = "test-support")]
    pub fn schedule_chat_task_for_test(
        self: &Rc<Self>,
        chat_id: &str,
        task: impl Future<Output = ExecutorResult<()>> + 'static,
    ) {
        drop(
            self.queue
                .schedule(chat_id, "fixture publication task", task),
        );
    }

    pub fn capture_commit_fanout(&self, chat_id: &str) -> LocalBoxFuture<'static, ()> {
        // In Bun, ledger/service.ts queues the commit microtask before
        // accepted-input-handler.ts #prepareDirect awaits admitInput and
        // markScheduled. The fanout scheduled by server-event-wiring.ts then
        // updates metadata before the command projects the accepted chat.
        let queue = self.queue.clone();
        let chat = chat_id.to_owned();
        let captured = self
            .deps
            .ledger
            .capture_after_commit_dispatch(chat_id, move || queue.capture_fanout(&chat));
        async move {
            if let Some(fanout) = captured.await {
                fanout.await;
            }
        }
        .boxed_local()
    }

    pub fn remove_failed_start(&self, chat: ChatId) -> LocalBoxFuture<'static, ExecutorResult<()>> {
        // Remove the chat after the committed rows, before waking later tasks
        // on the same queue. The original's terminal activity sees it gone.
        let queue = self.queue.clone();
        let registry = self.deps.registry.clone();
        let removed = self.deps.ledger.capture_after_commit_dispatch(&chat, {
            let id = chat.clone();
            move || {
                let remove_id = id.clone();
                Some(queue.after_fanout_async(&id, async move {
                    registry
                        .remove_chat_prepared(&remove_id, ChatRemovalReason::StartCompensation)
                        .await?;
                    Ok(())
                }))
            }
        });
        async move {
            let result = removed
                .await
                .ok_or("Start compensation was not dispatched")?;
            result.await
        }
        .boxed_local()
    }

    pub(crate) fn order_reload_reply(
        &self,
        chat_id: String,
        view_id: TranscriptViewId,
        reply: oneshot::Receiver<()>,
    ) -> LocalBoxFuture<'static, ()> {
        // Capture at cutover: later fanout may be queued behind the reply itself.
        let fanout = self.capture_commit_fanout(&chat_id);
        self.reload_replies
            .borrow_mut()
            .insert((chat_id, view_id), reply);
        fanout
    }

    fn schedule_after_prior_commits(
        &self,
        chat_id: &ChatId,
        activity: &'static str,
        task: impl Future<Output = ExecutorResult<()>> + 'static,
    ) -> Completion {
        let queue = self.queue.clone();
        let chat = chat_id.clone();
        // Capture only the committed prefix at this notification. Enqueue inside
        // its dispatch so a later commit cannot jump ahead, without waiting for
        // either the browser fanout or the ledger's async subscribers.
        let mut enqueued = self
            .deps
            .ledger
            .capture_after_commit_dispatch(chat_id, move || {
                Some(queue.schedule(&chat, activity, task))
            });
        match enqueued.as_mut().now_or_never() {
            Some(Some(completion)) => completion,
            Some(None) => futures::future::ready(()).boxed_local().shared(),
            None => self.queue.track("lifecycle enqueue", async move {
                if let Some(completion) = enqueued.await {
                    completion.await;
                }
                Ok(())
            }),
        }
    }

    pub async fn repair_chat_metadata(&self) -> ExecutorResult<()> {
        self.deps.metadata.repair().await;
        (self.deps.publish)(ServerWsMessage::ChatListRefreshRequested(
            ChatListRefreshRequestedMessage::new(
                ChatListInvalidationReason::MetadataRepaired,
                None,
            ),
        ))
    }

    fn on_commit(self: &Rc<Self>, event: &Rc<TranscriptCommitEvent>) -> ExecutorResult<()> {
        let chat_id = match event.as_ref() {
            TranscriptCommitEvent::Rows { chat_id, .. }
            | TranscriptCommitEvent::Session { chat_id, .. }
            | TranscriptCommitEvent::Permission { chat_id, .. }
            | TranscriptCommitEvent::RunEnded { chat_id, .. }
            | TranscriptCommitEvent::ViewReplaced { chat_id, .. } => chat_id,
        };
        let chat_id = ChatId::parse_str(chat_id)?;
        let registered = self.deps.registry.has_chat(&chat_id);
        let managed = self.deps.ledger.has_managed_lifecycle();
        let ledger_key = (registered && managed)
            .then(|| self.deps.ledger.capture_chat_key(&chat_id))
            .transpose()?;
        if let TranscriptCommitEvent::Rows { rows, .. } = event.as_ref()
            && rows.iter().any(|row| {
                matches!(
                    &row.data,
                    LedgerRowData::UserInput { .. }
                        | LedgerRowData::ProviderRow {
                            message: ChatMessage::User(_)
                        }
                )
            })
        {
            self.deps.metadata.clear_run_outcome(&chat_id, None);
        }
        let terminal_attempt = if let TranscriptCommitEvent::RunEnded {
            view_id, run_id, ..
        } = event.as_ref()
        {
            self.deps
                .metadata
                .capture_committed_outcome(&chat_id, view_id.as_str(), run_id)
        } else {
            None
        };
        if matches!(event.as_ref(), TranscriptCommitEvent::ViewReplaced { .. }) {
            self.deps.metadata.invalidate_transcript_view(&chat_id);
        }
        if registered {
            // A direct admission is still processing when its input reaches
            // commit observers, even if pre-run failure retires it before fanout.
            let active_direct_input = matches!(
                event.as_ref(),
                TranscriptCommitEvent::Rows { rows, queued_input: false, .. }
                    if rows.iter().any(|row| matches!(&row.data,
                        LedgerRowData::UserInput { detail } if !detail.steer))
            ) && self.deps.processing.phase(&chat_id).is_some();
            let wiring = Rc::clone(self);
            let commit = Rc::clone(event);
            let chat = chat_id.clone();
            let key = ledger_key.clone();
            self.queue.schedule_fanout(&chat_id, async move {
                wiring
                    .fanout(&chat, key.as_ref(), &commit, active_direct_input)
                    .await
            });
        }
        match event.as_ref() {
            TranscriptCommitEvent::RunEnded { row, .. } => {
                let outcome = match &row.data {
                    LedgerRowData::RunEnded {
                        outcome: RunOutcome::Finished,
                        ..
                    } => Some(ChatRunOutcome::Finished),
                    LedgerRowData::RunEnded {
                        outcome: RunOutcome::Failed,
                        ..
                    } => Some(ChatRunOutcome::Failed),
                    LedgerRowData::RunEnded {
                        outcome: RunOutcome::Interrupted,
                        ..
                    } => Some(ChatRunOutcome::Interrupted),
                    _ => None,
                };
                let wiring = Rc::clone(self);
                let chat = chat_id.clone();
                drop(
                    self.queue
                        .schedule(&chat_id, "chat activity publication", async move {
                            if managed && !wiring.is_current(&chat, ledger_key.as_ref()) {
                                return Ok(());
                            }
                            if wiring.deps.registry.has_chat(&chat)
                                && let Some(outcome) = outcome
                            {
                                wiring
                                    .deps
                                    .metadata
                                    .record_committed_outcome(terminal_attempt.as_ref(), outcome);
                            }
                            wiring.publish_activity(&chat)
                        }),
                );
            }
            TranscriptCommitEvent::ViewReplaced { view, .. } => {
                let wiring = Rc::clone(self);
                let chat = chat_id.clone();
                let reply = self
                    .reload_replies
                    .borrow_mut()
                    .remove(&(chat_id.to_string(), view.view_id.clone()));
                let key = ledger_key.clone();
                drop(
                    self.queue
                        .schedule(&chat_id, "chat activity publication", async move {
                            if let Some(reply) = reply {
                                let _ = reply.await;
                            }
                            if managed && !wiring.is_current(&chat, key.as_ref()) {
                                return Ok(());
                            }
                            wiring.publish_activity(&chat)
                        }),
                );
                let wiring = Rc::clone(self);
                let chat = chat_id.clone();
                drop(self.queue.track("chat activity recovery", async move {
                    if managed && !wiring.is_current(&chat, ledger_key.as_ref()) {
                        return Ok(());
                    }
                    if let Some(apply) =
                        wiring.deps.metadata.prepare_run_outcome_repair(&chat).await
                    {
                        let event_owner = wiring.clone();
                        wiring
                            .queue
                            .schedule(&chat, "chat activity repair publication", {
                                let chat = chat.clone();
                                async move {
                                    if event_owner.is_current(&chat, ledger_key.as_ref()) && apply()
                                    {
                                        event_owner.publish_activity(&chat)?;
                                    }
                                    Ok(())
                                }
                            })
                            .await;
                    }
                    Ok(())
                }));
            }
            TranscriptCommitEvent::Rows { rows, .. } => {
                for row in rows {
                    if let LedgerRowData::Notice {
                        detail: LedgerNoticeDetail::PreambleSelectionChanged(detail),
                        ..
                    } = &row.data
                    {
                        self.notify_chat_preambles_invalidated(&chat_id, detail.selection_revision);
                    }
                }
            }
            _ => {}
        }
        if let Some(mutation) = self.deps.feeds.apply_commit(event)? {
            self.schedule_transient_mutation(chat_id, mutation);
        }
        Ok(())
    }

    async fn fanout(
        &self,
        chat_id: &ChatId,
        key: Option<&LedgerKey>,
        event: &TranscriptCommitEvent,
        active_direct_input: bool,
    ) -> ExecutorResult<()> {
        if !self.is_current(chat_id, key) {
            return Ok(());
        }
        let (view_id, rows, run_id): (_, &[LedgerRow], _) = match event {
            TranscriptCommitEvent::Rows { view_id, rows, .. } => (view_id, rows, None),
            TranscriptCommitEvent::Session { view_id, row, .. }
            | TranscriptCommitEvent::Permission { view_id, row, .. } => {
                (view_id, std::slice::from_ref(row.as_ref()), None)
            }
            TranscriptCommitEvent::RunEnded {
                view_id,
                row,
                run_id,
                ..
            } => (
                view_id,
                std::slice::from_ref(row.as_ref()),
                Some(run_id.clone()),
            ),
            TranscriptCommitEvent::ViewReplaced {
                view,
                previous_view_id,
                ..
            } => {
                let _pin = if let Some(key) = key {
                    let Some(pin) = self.pin_fanout(key).await? else {
                        return Ok(());
                    };
                    Some(pin)
                } else {
                    None
                };
                if !self.is_current(chat_id, key) {
                    return Ok(());
                }
                (self.deps.replace_metadata)(chat_id.clone(), view.view_id.to_string()).await?;
                if self.is_current(chat_id, key) {
                    (self.deps.publish)(ServerWsMessage::ChatTranscriptReplaced(
                        ChatTranscriptReplacedMessage::new(
                            chat_id.to_string(),
                            previous_view_id.to_string(),
                            view.view_id.to_string(),
                            0,
                        ),
                    ))?;
                }
                return Ok(());
            }
        };
        let Some((first, last)) = rows.first().zip(rows.last()) else {
            return Err("Transcript commit has no rows".into());
        };
        let messages = ledger_rows_to_transcript_messages(chat_id, rows);
        let conversational: Vec<_> = rows
            .iter()
            .filter(|row| is_conversational_ledger_row(row))
            .filter_map(|row| ledger_row_to_message(chat_id, row))
            .collect();
        let queued_input = matches!(
            event,
            TranscriptCommitEvent::Rows {
                queued_input: true,
                ..
            }
        );
        let _pin = if let Some(ledger_key) = key
            && (!conversational.is_empty()
                || self.reads_resend_candidates(chat_id, queued_input, active_direct_input))
        {
            let Some(pin) = self.pin_fanout(ledger_key).await? else {
                return Ok(());
            };
            if !self.is_current(chat_id, key) {
                return Ok(());
            }
            Some(pin)
        } else {
            None
        };
        if !conversational.is_empty() {
            self.deps.metadata.update_from_appended_messages(
                chat_id,
                view_id.as_str(),
                &conversational,
                None,
            )?;
        }
        let candidates =
            if !self.reads_resend_candidates(chat_id, queued_input, active_direct_input) {
                vec![]
            } else if queued_input {
                // Dequeue commits the input before starting its turn. Fanout may
                // run after either activation or more commits; neither changes the
                // candidates at the dequeue's causal boundary.
                (self.deps.queued_resend_candidates)(
                    chat_id,
                    &TranscriptWatermark {
                        view_id: view_id.clone(),
                        ordinal: last.ordinal,
                    },
                )?
            } else {
                (self.deps.resend_candidates)(chat_id)?
            };
        (self.deps.publish)(ServerWsMessage::ChatMessages(ChatMessagesMessage::new(
            chat_id.to_string(),
            view_id.to_string(),
            messages,
            first.ordinal,
            last.ordinal,
            candidates,
            run_id,
            None,
            None,
        )))
    }

    /// Whether this fanout reads resend candidates for `chat_id`: for a
    /// dequeued input, or for rows committed while the chat is not processing,
    /// and only when the chat's resend lookup reads its ledger. A chat whose
    /// lookup reads none, such as a literal-execution agent, needs no ledger
    /// pin for a notice; pinning would reopen an evicted ledger.
    fn reads_resend_candidates(
        &self,
        chat_id: &ChatId,
        queued_input: bool,
        active_direct_input: bool,
    ) -> bool {
        (queued_input || (!active_direct_input && self.deps.processing.phase(chat_id).is_none()))
            && (self.deps.needs_resend_candidates)(chat_id)
    }

    fn is_current(&self, chat_id: &ChatId, key: Option<&LedgerKey>) -> bool {
        self.deps.registry.has_chat(chat_id)
            && if self.deps.ledger.has_managed_lifecycle() {
                key.is_some_and(|key| {
                    self.deps
                        .ledger
                        .capture_chat_key(chat_id)
                        .is_ok_and(|current| current == *key)
                })
            } else {
                true
            }
    }

    async fn pin_fanout(
        &self,
        key: &LedgerKey,
    ) -> ExecutorResult<Option<garcon_ledger::store::LedgerPin>> {
        match self.deps.ledger.probe_existing_pinned(key).await {
            Err(error) if matches!(error.downcast_ref(), Some(LedgerAdmissionError::Retired)) => {
                Ok(None)
            }
            result => result,
        }
    }

    fn schedule_transient_mutation(
        self: &Rc<Self>,
        chat_id: ChatId,
        mutation: ChatTransientFeedMutation,
    ) {
        let wiring = Rc::clone(self);
        let chat = chat_id.clone();
        drop(
            self.queue
                .schedule(&chat_id, "transient feed mutation", async move {
                    (wiring.deps.publish)(ServerWsMessage::ChatTransientFeedMutation(
                        ChatTransientFeedMutationMessage::new(
                            mutation.server_instance_id,
                            mutation.chat_id,
                            mutation.transcript_view_id,
                            mutation.transient_revision,
                            mutation.mutation,
                        ),
                    ))?;
                    wiring.publish_activity(&chat)
                }),
        );
    }

    fn publish_activity(&self, chat_id: &ChatId) -> ExecutorResult<()> {
        self.publish_activity_at(chat_id, self.deps.processing.phase(chat_id))
    }

    fn publish_activity_at(
        &self,
        chat_id: &ChatId,
        phase: Option<ChatProcessingPhase>,
    ) -> ExecutorResult<()> {
        if !self.deps.registry.has_chat(chat_id) {
            return Ok(());
        }
        let status = project_chat_activity_status(
            phase,
            self.deps.feeds.has_pending_user_action(chat_id),
            self.deps.metadata.get_run_outcome(chat_id),
        );
        (self.deps.publish)(ServerWsMessage::ChatActivityUpdated(
            ChatActivityUpdatedMessage::new(chat_id.to_string(), status),
        ))
    }
}

fn permission_control(control: &RetiredPermissionControl) -> PermissionControl<'_> {
    PermissionControl {
        chat_id: &control.chat_id,
        view_id: control.view_id.as_str(),
        run_id: &control.run_id,
        occurrence_id: &control.permission_occurrence_id,
    }
}
