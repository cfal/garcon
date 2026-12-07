use std::{cell::RefCell, collections::HashMap, error::Error, rc::Rc};

use futures::future::LocalBoxFuture;
use garcon_base::{listener_set::ListenerSet, subscription::Subscription};
use garcon_contract::{
    chat_activity::ChatRunOutcome,
    cli_presentation::{CliBodyDisclosure, CliPresentation, CliRowFormat},
    command_output::CommandWorkingDirectory,
};
use garcon_interface::producer::AgentFinalResponse;
use garcon_js::clock::{Clock, SystemClock, to_iso_string};

use crate::{
    contracts::{
        AppendChatRowRequest, AppendChatRowResult, InputComposition, LedgerAgentSwitchDetail,
        LedgerCliRowNoticeDetail, LedgerRow, LedgerRowData, LedgerRowDraft,
        TranscriptNativeActivityState, TranscriptView, TranscriptViewId, transcript_view_id,
    },
    sqlite_operations::LedgerResult,
    store::{LedgerAdmissionError, LedgerKey, LedgerPin, ManagedStagedView, TranscriptLedgerStore},
};

mod carryover;
mod commit_notifications;
mod input;
mod notices;
mod permissions;
mod producer;
use commit_notifications::CommitNotifications;
pub use commit_notifications::{TranscriptCommitListener, TranscriptCommitWork};
pub use input::AppendInput;
pub use notices::TranscriptNoticeInput;
pub use permissions::{
    PermissionActionability, PermissionActionabilityChange, PermissionResolutionClaim,
    RetiredPermissionControl,
};
use producer::ProducerState;
pub use producer::{
    GarconCommandSink, LedgerSyncListener, RunAbandonedListener, SessionCommitListener,
    TranscriptRunRef, TranscriptSessionCommitEvent,
};

#[derive(Debug, Clone, PartialEq)]
pub enum TranscriptCommitEvent {
    Rows {
        chat_id: String,
        view_id: TranscriptViewId,
        rows: Vec<LedgerRow>,
        queued_input: bool,
    },
    Session {
        chat_id: String,
        view_id: TranscriptViewId,
        row: Box<LedgerRow>,
    },
    Permission {
        chat_id: String,
        view_id: TranscriptViewId,
        run_id: Option<String>,
        row: Box<LedgerRow>,
    },
    RunEnded {
        chat_id: String,
        view_id: TranscriptViewId,
        run_id: String,
        row: Box<LedgerRow>,
        final_response: Option<AgentFinalResponse>,
        working_directory: Option<CommandWorkingDirectory>,
    },
    ViewReplaced {
        chat_id: String,
        previous_view_id: TranscriptViewId,
        view: TranscriptView,
    },
}

pub struct AppendChatRowInput<'a> {
    pub view_id: &'a TranscriptViewId,
    pub client_message_id: &'a str,
    pub presentation: &'a CliPresentation,
    pub format: CliRowFormat,
    pub disclosure: CliBodyDisclosure,
    pub title: Option<&'a str>,
    pub content: &'a str,
}

pub type LedgerListenerErrorHandler = dyn Fn(Box<dyn Error>);
pub type InputCommitListener = dyn Fn(&str, &TranscriptViewId);

#[derive(Default)]
pub struct TranscriptLedgerServiceOptions {
    pub clock: Option<Rc<dyn Clock>>,
    pub on_listener_error: Option<Rc<LedgerListenerErrorHandler>>,
    pub create_run_id: Option<Rc<dyn Fn() -> String>>,
    pub create_claim_id: Option<Rc<dyn Fn() -> String>>,
    pub server_instance_id: Option<String>,
    pub command_sink: Option<Rc<GarconCommandSink>>,
}

/// Commits synchronously on the controller's LocalSet and defers transcript event delivery.
pub struct TranscriptLedgerService {
    store: Rc<TranscriptLedgerStore>,
    clock: Rc<dyn Clock>,
    notifications: Rc<CommitNotifications>,
    input_commits: Rc<ListenerSet<InputCommitListener>>,
    producers: ProducerState,
    prepared_inputs: RefCell<HashMap<(String, String), Rc<InputComposition>>>,
}

impl TranscriptLedgerService {
    pub(crate) fn store(&self) -> &Rc<TranscriptLedgerStore> {
        &self.store
    }

    pub fn new(
        store: Rc<TranscriptLedgerStore>,
        mut options: TranscriptLedgerServiceOptions,
    ) -> Self {
        let producers = ProducerState::new(&mut options);
        Self {
            store,
            clock: options.clock.unwrap_or_else(|| Rc::new(SystemClock)),
            notifications: Rc::new(CommitNotifications::new(
                options.on_listener_error.unwrap_or_else(|| Rc::new(|_| {})),
            )),
            input_commits: Rc::default(),
            producers,
            prepared_inputs: RefCell::default(),
        }
    }

    pub fn native_activity_state(
        &self,
        chat_id: &str,
    ) -> LedgerResult<TranscriptNativeActivityState> {
        self.store.native_activity_state(chat_id)
    }

    pub async fn last_run_outcome(
        &self,
        chat_id: &str,
        view_id: &str,
    ) -> LedgerResult<Option<ChatRunOutcome>> {
        self.store
            .last_run_outcome(chat_id, &transcript_view_id(view_id)?)
            .await
    }

    /// Subscribes to committed rows and view replacements.
    pub fn subscribe(&self, listener: Rc<TranscriptCommitListener>) -> Subscription {
        self.notifications.subscribe(listener)
    }

    /// Runs before the input can reach the provider, unlike deferred row notifications.
    pub fn subscribe_input_committed(&self, listener: Rc<InputCommitListener>) -> Subscription {
        self.input_commits.subscribe_unique(listener)
    }

    pub async fn drain_commit_notifications(&self) {
        self.notifications.drain().await;
    }

    /// Captures a subscriber's state after dispatching the chat's commits accepted so far.
    pub fn capture_after_commit_dispatch<T: Default + 'static>(
        &self,
        chat_id: &str,
        capture: impl FnOnce() -> T + 'static,
    ) -> LocalBoxFuture<'static, T> {
        self.notifications.capture_after_dispatch(chat_id, capture)
    }

    /// The caller checks ownership under the shared chat mutation lock before calling.
    pub fn append_chat_row(
        &self,
        chat_id: &str,
        input: AppendChatRowInput<'_>,
    ) -> LedgerResult<AppendChatRowResult> {
        let at = to_iso_string(self.clock.now_ms())?;
        let detail = LedgerCliRowNoticeDetail {
            client_message_id: input.client_message_id.into(),
            presentation: serde_json::to_value(input.presentation)?.into(),
            format: input.format,
            disclosure: input.disclosure,
            title: input.title.map(str::to_owned),
        };
        let result = self.store.append_chat_row(
            chat_id,
            AppendChatRowRequest {
                view_id: input.view_id,
                at: &at,
                message: input.content,
                detail: &detail,
            },
        )?;
        if result.inserted {
            self.notifications.notify(TranscriptCommitEvent::Rows {
                chat_id: chat_id.into(),
                view_id: input.view_id.clone(),
                rows: vec![result.row.clone()],
                queued_input: false,
            });
        }
        Ok(result)
    }

    pub fn replace_current_view(
        &self,
        chat_id: &str,
        expected_view_id: &TranscriptViewId,
        staging_view_id: &TranscriptViewId,
    ) -> LedgerResult<TranscriptView> {
        self.store.require_unmanaged_lifecycle()?;
        self.close_producer(chat_id)?;
        let view = match self
            .store
            .replace_current_view(chat_id, expected_view_id, staging_view_id)
        {
            Ok(view) => view,
            Err(failure) => match self.store.current_view(chat_id)? {
                Some(current) if &current.view_id == staging_view_id => current,
                _ => return Err(failure),
            },
        };
        self.publish_replaced_view(chat_id, expected_view_id, &view);
        Ok(view)
    }

    pub fn replace_managed_current_view(
        &self,
        staged: &mut ManagedStagedView,
        pin: &LedgerPin,
    ) -> LedgerResult<TranscriptView> {
        let (key, previous) = staged.replacement_source(&self.store, pin)?;
        let (chat_id, previous) = (key.chat_id().to_owned(), previous.clone());
        self.close_producer(&chat_id)?;
        let view = self.store.replace_managed_current_view(staged, pin)?;
        self.publish_replaced_view(&chat_id, &previous, &view);
        Ok(view)
    }

    fn publish_replaced_view(
        &self,
        chat_id: &str,
        previous: &TranscriptViewId,
        view: &TranscriptView,
    ) {
        self.producers.permissions.borrow_mut().clear_chat(chat_id);
        self.clear_prepared_inputs(chat_id);
        self.notifications
            .notify(TranscriptCommitEvent::ViewReplaced {
                chat_id: chat_id.into(),
                previous_view_id: previous.clone(),
                view: view.clone(),
            });
    }

    pub fn append_agent_switch(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        detail: LedgerAgentSwitchDetail,
    ) -> LedgerResult<LedgerRow> {
        let mut rows = self.store.append(
            chat_id,
            view_id,
            &[LedgerRowDraft {
                at: to_iso_string(self.clock.now_ms())?,
                provider_meta: None,
                data: LedgerRowData::AgentSwitch { detail },
            }],
        )?;
        // INFALLIBLE: the append received exactly one draft.
        let row = rows.pop().expect("materialized agent-switch row");
        self.notifications.notify(TranscriptCommitEvent::Rows {
            chat_id: chat_id.into(),
            view_id: view_id.clone(),
            rows: vec![row.clone()],
            queued_input: false,
        });
        Ok(row)
    }

    pub fn close_chat(&self, chat_id: &str) -> LedgerResult<()> {
        self.store.require_unmanaged_lifecycle()?;
        self.retire_chat_producer(chat_id)?;
        self.store.close_chat(chat_id)
    }

    pub async fn close_managed_chat(&self, chat_id: &str) -> LedgerResult<()> {
        let key = self.store.capture_chat_key(chat_id)?;
        self.retire_chat_producer(chat_id)?;
        self.store.close_managed_chat(&key).await
    }

    pub async fn delete_managed_chat(&self, key: &LedgerKey) -> LedgerResult<()> {
        if self.store.capture_chat_key(key.chat_id())? != *key {
            return Err(LedgerAdmissionError::Retired.into());
        }
        self.retire_chat_producer(key.chat_id())?;
        self.store.delete_chat(key).await
    }

    fn retire_chat_producer(&self, chat_id: &str) -> LedgerResult<()> {
        self.close_producer(chat_id)?;
        self.producers
            .active_runs
            .borrow_mut()
            .shift_remove(chat_id);
        self.producers.permissions.borrow_mut().clear_chat(chat_id);
        self.clear_prepared_inputs(chat_id);
        Ok(())
    }

    pub fn close(&self) -> LedgerResult<()> {
        self.store.require_unmanaged_lifecycle()?;
        self.retire_all_producers()?;
        self.store.close()
    }

    pub async fn trim_idle_writers(&self) {
        self.store.trim_idle_writers().await;
    }

    /// Retires producers and waits for the store's terminal shutdown result.
    pub async fn drain_managed_for_shutdown(&self) -> LedgerResult<()> {
        self.retire_all_producers()?;
        self.store.close_managed_for_shutdown().await
    }

    /// Joins the activity readers, the unmanaged store's only off-loop
    /// handles, before the synchronous writer close, then settles trash removal.
    pub async fn drain_unmanaged_for_shutdown(&self) -> LedgerResult<()> {
        self.store.require_unmanaged_lifecycle()?;
        self.store.seal_activity_readers().await;
        let result = self.close_for_shutdown();
        self.wait_for_trash_removals().await;
        self.store.remove_empty_trash_after_shutdown().await;
        result
    }

    pub async fn reset_managed(&self) -> LedgerResult<()> {
        self.retire_all_producers()?;
        self.store.reset_managed().await
    }

    fn retire_all_producers(&self) -> LedgerResult<()> {
        loop {
            let next = self.producers.leases.borrow().values().next().cloned();
            let Some(lease) = next else { break };
            lease.close()?;
        }
        self.producers.active_runs.borrow_mut().clear();
        drop(self.producers.permissions.replace(Default::default()));
        self.prepared_inputs.borrow_mut().clear();
        self.producers.session_listeners.clear();
        self.producers.run_ended.clear();
        self.producers.run_abandoned.clear();
        self.producers.retired.clear();
        self.producers.actionability.clear();
        Ok(())
    }

    pub fn has_managed_lifecycle(&self) -> bool {
        self.store.uses_managed_residency()
    }

    pub fn close_for_shutdown(&self) -> LedgerResult<()> {
        self.store.require_unmanaged_lifecycle()?;
        let result = self.close();
        self.store.seal();
        result
    }

    pub async fn wait_for_trash_removals(&self) {
        self.store.wait_for_trash_removals().await;
    }

    fn clear_prepared_inputs(&self, chat_id: &str) {
        self.prepared_inputs
            .borrow_mut()
            .retain(|(id, _), _| id != chat_id);
    }
}
