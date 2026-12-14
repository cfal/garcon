use std::{cell::RefCell, collections::HashMap, rc::Rc};

use futures::{
    FutureExt,
    future::{LocalBoxFuture, Shared},
};
use garcon_base::{event_loop::microtask_hop, subscription::Subscription};
use garcon_contract::error_codes::ErrorCode;
use garcon_interface::producer::AgentRunFailureDetail;
use garcon_ledger::{
    contracts::{LedgerRowData, RunOrigin, RunOutcome},
    service::{TranscriptCommitEvent, TranscriptCommitWork, TranscriptLedgerService},
};
use tokio::sync::oneshot;

use crate::{
    command_ledger::CommandLedger,
    event_bus::{AgentEventBus, AgentRunCompletionOutcome, CommittedRunOutcome},
    listener_dispatch::{ListenerWork, dispatch_listeners_sequentially},
};

use super::AgentRegistry;

pub(crate) type RegistryTranscriptListener =
    dyn for<'a> Fn(&'a Rc<TranscriptCommitEvent>) -> ListenerWork<'a>;

type TerminalEnqueue = Shared<LocalBoxFuture<'static, ()>>;
pub(super) type TerminalDispatch = RefCell<HashMap<(String, String), TerminalEnqueue>>;

impl AgentRegistry {
    pub fn events(&self) -> &AgentEventBus {
        &self.events
    }

    pub fn subscribe_transcript_commits(
        &self,
        listener: Rc<RegistryTranscriptListener>,
    ) -> Subscription {
        self.transcript_listeners.subscribe_unique(listener)
    }

    pub async fn wait_for_terminal_enqueue(
        self: &Rc<Self>,
        ledger: &TranscriptLedgerService,
        chat_id: &str,
        run_id: &str,
    ) {
        if let Some(enqueued) = ledger
            .capture_after_commit_dispatch(chat_id, {
                let registry = self.clone();
                let run = (chat_id.to_owned(), run_id.to_owned());
                move || registry.terminal_dispatch.borrow().get(&run).cloned()
            })
            .await
        {
            enqueued.await;
        }
    }

    pub fn bind_transcript_commits(
        self: &Rc<Self>,
        ledger: &TranscriptLedgerService,
        command_ledger: Rc<CommandLedger>,
    ) -> Subscription {
        let owner = Rc::downgrade(self);
        let off_rows = ledger.subscribe_provider_rows_committed(Rc::new({
            let owner = owner.clone();
            move |event| {
                if let Some(registry) = owner.upgrade() {
                    registry.sessions.observe_native_checkpoint_rows(event);
                }
                Ok(())
            }
        }));
        let off_committed = ledger.subscribe_run_ended_committed(Rc::new({
            let owner = owner.clone();
            move |run| {
                if let Some(registry) = owner.upgrade() {
                    registry.sessions.settle_native_checkpoint(run);
                    if !run.terminal.as_ref().is_some_and(|terminal| {
                        terminal.origin == RunOrigin::Provider
                            && terminal.outcome == RunOutcome::Finished
                    }) {
                        registry
                            .sessions
                            .fence_script_producer(&run.chat_id, &run.run_id);
                    }
                    registry
                        .events
                        .retain_committed_terminal(&run.chat_id, &run.run_id);
                }
                Ok(())
            }
        }));
        let off_abandoned = ledger.subscribe_run_abandoned(Rc::new({
            let owner = owner.clone();
            move |run| {
                let Some(registry) = owner.upgrade() else {
                    return TranscriptCommitWork::Complete(Ok(()));
                };
                registry.sessions.abort_publication(&run.chat_id, &run.run_id);
                TranscriptCommitWork::Pending(Box::pin(async move {
                    registry.events.publish_run_failed(&run.chat_id, &run.run_id, &AgentRunFailureDetail {
                        code: ErrorCode::TRANSCRIPT_UNAVAILABLE.as_str().into(),
                        message: Some("Transcript storage failed. Check server storage and restart the server before continuing this chat.".into()),
                    }, None).await;
                    Ok(())
                }))
            }
        }));
        let off_transcript = ledger.subscribe(Rc::new(move |event| {
            let Some(registry) = owner.upgrade() else {
                return TranscriptCommitWork::Complete(Ok(()));
            };
            if let TranscriptCommitEvent::ViewReplaced { chat_id, .. } = event.as_ref() {
                registry.sessions.forget_native_checkpoint(chat_id);
            }
            let terminal = if let TranscriptCommitEvent::RunEnded {
                chat_id,
                run_id,
                row,
                ..
            } = event.as_ref()
            {
                registry.sessions.run_terminal_committed(chat_id, run_id);
                if matches!(
                    row.data,
                    LedgerRowData::RunEnded {
                        outcome: RunOutcome::Interrupted | RunOutcome::Failed,
                        ..
                    }
                ) {
                    let key = (chat_id.clone(), run_id.clone());
                    let (enqueued, wait) = oneshot::channel();
                    registry.terminal_dispatch.borrow_mut().insert(
                        key.clone(),
                        async move {
                            let _ = wait.await;
                        }
                        .boxed_local()
                        .shared(),
                    );
                    Some((key, enqueued))
                } else {
                    None
                }
            } else {
                None
            };
            let mut fanout = Box::pin({
                let (registry, event) = (registry.clone(), event.clone());
                async move { registry.dispatch_transcript_listeners(&event).await }
            });
            let fanout_complete = fanout.as_mut().now_or_never().is_some();
            let command_ledger = command_ledger.clone();
            TranscriptCommitWork::Pending(Box::pin(async move {
                if !fanout_complete {
                    fanout.await;
                }
                match event.as_ref() {
                    TranscriptCommitEvent::Session { chat_id, .. } => {
                        registry.events.publish_session(chat_id).await;
                    }
                    TranscriptCommitEvent::RunEnded {
                        chat_id,
                        run_id,
                        final_response,
                        working_directory,
                        row,
                        ..
                    } => {
                        if let Err(error) = command_ledger
                            .set_turn_result(chat_id, run_id, final_response.as_ref())
                            .await
                        {
                            registry.logger.error(&format!(
                                "Transcript listener failed ({chat_id}, run-ended): {error}"
                            ));
                        }
                        microtask_hop().await;
                        let LedgerRowData::RunEnded { outcome, error, .. } = &row.data else {
                            return Err(
                                "Run-ended notification does not contain a terminal row".into()
                            );
                        };
                        let outcome = match outcome {
                            RunOutcome::Finished => {
                                CommittedRunOutcome::Completed(AgentRunCompletionOutcome::Finished)
                            }
                            RunOutcome::Interrupted => CommittedRunOutcome::Completed(
                                AgentRunCompletionOutcome::Interrupted,
                            ),
                            RunOutcome::Failed => CommittedRunOutcome::Failed(error.clone()),
                        };
                        let mut publication = Box::pin(registry.events.publish_run_ended(
                            chat_id,
                            run_id,
                            outcome,
                            working_directory.clone(),
                        ));
                        if let Some((key, enqueued)) = terminal {
                            let complete = publication.as_mut().now_or_never().is_some();
                            registry.terminal_dispatch.borrow_mut().remove(&key);
                            let _ = enqueued.send(());
                            if !complete {
                                publication.await;
                            }
                        } else {
                            publication.await;
                        }
                    }
                    _ => {}
                }
                Ok(())
            }))
        }));
        Subscription::new(move || {
            drop(off_rows);
            drop(off_transcript);
            drop(off_abandoned);
            drop(off_committed);
        })
    }

    async fn dispatch_transcript_listeners(&self, event: &Rc<TranscriptCommitEvent>) {
        let chat_id = match event.as_ref() {
            TranscriptCommitEvent::Rows { chat_id, .. }
            | TranscriptCommitEvent::Session { chat_id, .. }
            | TranscriptCommitEvent::Permission { chat_id, .. }
            | TranscriptCommitEvent::RunEnded { chat_id, .. }
            | TranscriptCommitEvent::ViewReplaced { chat_id, .. } => chat_id,
        };
        dispatch_listeners_sequentially(
            self.transcript_listeners.iter_live(),
            |listener| listener(event),
            |error| {
                self.logger
                    .error(&format!("Transcript listener failed ({chat_id}): {error}"));
            },
        )
        .await;
    }
}
