use std::{
    cell::RefCell,
    collections::HashMap,
    rc::{Rc, Weak},
};

use futures::future::LocalBoxFuture;
use garcon_base::{errors::NamedError, listener_set::ListenerSet, subscription::Subscription};
use garcon_contract::{
    chat_types::{AssistantMessage, ChatMessage},
    command_output::CommandWorkingDirectory,
    garcon_commands::extract_garcon_commands,
    script_frame::extract_script,
};
use garcon_interface::producer::{
    AgentFinalResponse, AgentProducerEvent, AgentRunFailureDetail, AgentRunOutcome,
};
use garcon_js::{clock::to_iso_string, trim};
use indexmap::IndexMap;
use serde_json::json;

use crate::{
    contracts::{
        LedgerRow, LedgerRowData, LedgerRowDraft, RunOrigin, RunOutcome, TranscriptViewId,
    },
    errors::{LedgerError, TranscriptSinkClosedError},
    garcon_command_publication::{
        CommittedLegacyCommand, CommittedScript, GarconCommandDispatch, ProducerPublication,
        canonicalize_garcon_producer_rows, canonicalize_managed_producer_rows,
        dispatch_garcon_commands,
    },
    garcon_command_request::notice,
    producer_lease::{ProducerLease, ProducerWrite, WriterReadiness},
    sqlite_operations::LedgerResult,
    store::{
        LedgerAdmissionError, LedgerKey, LedgerKeyError, LedgerPin, PinAcquireError,
        PinInstalledError, WritablePinError, in_ledger_callback,
    },
};

use super::{
    TranscriptCommitEvent, TranscriptCommitWork, TranscriptLedgerService,
    TranscriptLedgerServiceOptions,
    permissions::{
        PermissionActionabilityChange, PermissionState, RetiredPermissionControl,
        provider_permission,
    },
};

pub type GarconCommandSink = dyn for<'a> Fn(GarconCommandDispatch<'a>) -> LedgerResult<()>;
pub(crate) type LedgerSyncListener<T> = dyn Fn(&T) -> LedgerResult<()>;
pub(crate) type SessionCommitListener =
    dyn for<'a> Fn(TranscriptSessionCommitEvent<'a>) -> LedgerResult<()>;
pub(super) type ActiveRunStartedListener = dyn Fn(&str);
pub type RunAbandonedListener = dyn Fn(Rc<TranscriptRunRef>) -> TranscriptCommitWork;
pub type ProviderRowsCommitListener =
    dyn for<'a> Fn(&ProviderRowsCommitEvent<'a>) -> LedgerResult<()>;

pub struct ProviderRowsCommitEvent<'a> {
    pub chat_id: &'a str,
    pub view_id: &'a TranscriptViewId,
    pub run_id: Option<&'a str>,
    pub rows: &'a [LedgerRow],
    pub workflow_signal_rejected: bool,
    pub scripts: Vec<CommittedScript<'a>>,
    pub legacy_commands: Vec<CommittedLegacyCommand<'a>>,
    pub managed: bool,
    pub emit_only: bool,
}

pub struct TranscriptSessionCommitEvent<'a> {
    pub chat_id: &'a str,
    pub view_id: &'a TranscriptViewId,
    pub row: &'a LedgerRow,
}

#[derive(Debug, Clone)]
pub struct TranscriptRunRef {
    pub chat_id: String,
    pub run_id: String,
    pub terminal: Option<TranscriptRunTerminal>,
}

#[derive(Debug, Clone)]
pub struct TranscriptRunTerminal {
    pub origin: RunOrigin,
    pub outcome: RunOutcome,
    pub view_id: TranscriptViewId,
    pub ordinal: u64,
}

pub(super) struct ActiveRun {
    id: String,
    pin: Rc<LedgerPin>,
    managed: bool,
}

pub(crate) struct LeaseWriter {
    service: Weak<TranscriptLedgerService>,
    chat_id: String,
    key: LedgerKey,
}

impl LeaseWriter {
    pub(crate) fn readiness(&self) -> WriterReadiness {
        let Some(service) = self.service.upgrade() else {
            return WriterReadiness::Ready(None);
        };
        if service
            .producers
            .active_runs
            .borrow()
            .contains_key(&self.chat_id)
        {
            return WriterReadiness::Ready(None);
        }
        match service.pin_installed(&self.key) {
            Ok(pin) => WriterReadiness::Ready(Some(pin)),
            Err(PinInstalledError::Admission(
                LedgerAdmissionError::NotInstalled | LedgerAdmissionError::CheckoutBusy,
            )) => WriterReadiness::Cold,
            Err(_) => WriterReadiness::Ready(None),
        }
    }

    pub(crate) fn warm(&self) -> LocalBoxFuture<'static, LedgerResult<Option<LedgerPin>>> {
        let store = self.service.upgrade().map(|service| service.store.clone());
        let key = self.key.clone();
        Box::pin(async move {
            match store {
                Some(store) => Ok(store.probe_existing_writable_pinned(&key).await?),
                None => Ok(None),
            }
        })
    }
}

pub(super) struct ProducerState {
    pub(super) leases: RefCell<IndexMap<String, Rc<ProducerLease>>>,
    pub(super) run_started: Rc<ListenerSet<ActiveRunStartedListener>>,
    pub(super) run_removed: Rc<ListenerSet<dyn Fn()>>,
    pub(super) active_runs: RefCell<IndexMap<String, ActiveRun>>,
    pub(super) permissions: RefCell<PermissionState>,
    #[cfg(feature = "test-support")]
    pub(super) fail_permission_restore: RefCell<Option<RetiredPermissionControl>>,
    pub(super) retired: Rc<ListenerSet<LedgerSyncListener<RetiredPermissionControl>>>,
    pub(super) actionability: Rc<ListenerSet<LedgerSyncListener<PermissionActionabilityChange>>>,
    pub(super) session_listeners: Rc<ListenerSet<SessionCommitListener>>,
    pub(super) provider_rows: Rc<ListenerSet<ProviderRowsCommitListener>>,
    workflow_signal_runs: Rc<RefCell<HashMap<String, String>>>,
    pub(super) run_ended: Rc<ListenerSet<LedgerSyncListener<TranscriptRunRef>>>,
    pub(super) run_abandoned: Rc<ListenerSet<RunAbandonedListener>>,
    pub(super) server_instance_id: String,
    pub(super) create_claim_id: Rc<dyn Fn() -> String>,
    create_run_id: Rc<dyn Fn() -> String>,
    command_sink: Rc<GarconCommandSink>,
}

impl ProducerState {
    pub(super) fn new(options: &mut TranscriptLedgerServiceOptions) -> Self {
        let random_id = || uuid::Uuid::new_v4().to_string();
        Self {
            leases: RefCell::default(),
            active_runs: RefCell::default(),
            run_started: Rc::default(),
            run_removed: Rc::default(),
            permissions: RefCell::default(),
            #[cfg(feature = "test-support")]
            fail_permission_restore: RefCell::default(),
            retired: Rc::default(),
            actionability: Rc::default(),
            session_listeners: Rc::default(),
            provider_rows: Rc::default(),
            workflow_signal_runs: Rc::default(),
            run_ended: Rc::default(),
            run_abandoned: Rc::default(),
            server_instance_id: options.server_instance_id.take().unwrap_or_else(random_id),
            create_claim_id: options
                .create_claim_id
                .take()
                .unwrap_or_else(|| Rc::new(random_id)),
            create_run_id: options
                .create_run_id
                .take()
                .unwrap_or_else(|| Rc::new(random_id)),
            command_sink: options
                .command_sink
                .take()
                .unwrap_or_else(|| Rc::new(|_: GarconCommandDispatch<'_>| Ok(()))),
        }
    }
}

struct TerminalFact {
    origin: RunOrigin,
    outcome: RunOutcome,
    error: Option<AgentRunFailureDetail>,
    final_response: Option<AgentFinalResponse>,
    working_directory: Option<CommandWorkingDirectory>,
}

impl TerminalFact {
    fn core(outcome: RunOutcome, error: Option<AgentRunFailureDetail>) -> Self {
        Self {
            origin: RunOrigin::Core,
            outcome,
            error,
            final_response: None,
            working_directory: None,
        }
    }
}

impl TranscriptLedgerService {
    pub fn capture_chat_key(&self, chat: &str) -> Result<LedgerKey, LedgerKeyError> {
        self.store.capture_chat_key(chat)
    }

    pub async fn ensure_open_pinned(&self, key: &LedgerKey) -> Result<LedgerPin, WritablePinError> {
        self.store.ensure_open_pinned(key).await
    }

    pub async fn probe_existing_pinned(
        &self,
        key: &LedgerKey,
    ) -> Result<Option<LedgerPin>, PinAcquireError> {
        self.store.probe_existing_pinned(key).await
    }

    pub async fn probe_existing_writable_pinned(
        &self,
        key: &LedgerKey,
    ) -> Result<Option<LedgerPin>, WritablePinError> {
        self.store.probe_existing_writable_pinned(key).await
    }

    pub fn pin_installed(&self, key: &LedgerKey) -> Result<LedgerPin, PinInstalledError> {
        self.store.pin_installed(key)
    }

    pub fn subscribe_session_committed(&self, listener: Rc<SessionCommitListener>) -> Subscription {
        self.producers.session_listeners.subscribe_unique(listener)
    }

    pub fn subscribe_provider_rows_committed(
        &self,
        listener: Rc<ProviderRowsCommitListener>,
    ) -> Subscription {
        self.producers.provider_rows.subscribe_unique(listener)
    }

    pub fn accept_workflow_signals(&self, chat_id: &str, run_id: &str) -> Subscription {
        let runs = self.producers.workflow_signal_runs.clone();
        runs.borrow_mut().insert(chat_id.into(), run_id.into());
        let (chat_id, run_id) = (chat_id.to_owned(), run_id.to_owned());
        Subscription::new(move || {
            let mut runs = runs.borrow_mut();
            if runs.get(&chat_id) == Some(&run_id) {
                runs.remove(&chat_id);
            }
        })
    }

    fn accepts_workflow_signals(&self, chat_id: &str, run_id: Option<&str>) -> bool {
        run_id.is_some_and(|run_id| {
            self.producers
                .workflow_signal_runs
                .borrow()
                .get(chat_id)
                .is_some_and(|accepted| accepted == run_id)
        })
    }

    pub fn subscribe_run_ended_committed(
        &self,
        listener: Rc<LedgerSyncListener<TranscriptRunRef>>,
    ) -> Subscription {
        self.producers.run_ended.subscribe_unique(listener)
    }

    pub fn subscribe_active_run_started(
        &self,
        listener: Rc<ActiveRunStartedListener>,
    ) -> Subscription {
        self.producers.run_started.subscribe_unique(listener)
    }

    pub fn subscribe_active_run_removed(&self, listener: Rc<dyn Fn()>) -> Subscription {
        self.producers.run_removed.subscribe_unique(listener)
    }

    pub fn subscribe_run_abandoned(&self, listener: Rc<RunAbandonedListener>) -> Subscription {
        self.producers.run_abandoned.subscribe_unique(listener)
    }

    pub fn open_producer(
        self: &Rc<Self>,
        chat_id: &str,
        owner_agent_id: &str,
    ) -> LedgerResult<Rc<ProducerLease>> {
        if owner_agent_id.is_empty() {
            return Err(type_error("Producer owner agent ID is required"));
        }
        let key = self.capture_chat_key(chat_id)?;
        let _pin = self.pin_installed(&key)?;
        let view_id = self
            .store
            .current_view(chat_id)?
            .ok_or_else(|| type_error(format!("Transcript view is not initialized for {chat_id}")))?
            .view_id;
        if self
            .producers
            .leases
            .borrow()
            .get(chat_id)
            .is_some_and(|lease| !lease.closed())
        {
            return Err(type_error(format!(
                "Transcript producer sink is already open for {chat_id}"
            )));
        }
        let owner = owner_agent_id.to_owned();
        let chat = chat_id.to_owned();
        let closing_chat = chat.clone();
        let weak = Rc::downgrade(self);
        let closing_service = weak.clone();
        let writer = LeaseWriter {
            service: weak.clone(),
            chat_id: chat.clone(),
            key: key.clone(),
        };
        let lease = ProducerLease::with_disposition(
            move |lease, event, settled| {
                in_ledger_callback(|| {
                    let service = weak.upgrade().ok_or(TranscriptSinkClosedError)?;
                    if !service.current_producer(&chat, lease) {
                        return Err(TranscriptSinkClosedError.into());
                    }
                    let _pin = service.publication_pin(&chat, &key)?;
                    match service.publish(&chat, &view_id, &owner, event, settled) {
                        Err(error) if is_fenced(error.as_ref()) => {
                            if let Some(run_id) = service.active_run_id(&chat) {
                                service.abandon_run(&chat, &run_id)?;
                            }
                            Err(error)
                        }
                        result => result,
                    }
                })
            },
            move |lease| {
                if let Some(service) = closing_service.upgrade() {
                    if service.current_producer(&closing_chat, lease) {
                        service
                            .producers
                            .leases
                            .borrow_mut()
                            .shift_remove(&closing_chat);
                    }
                    service.take_active_run(&closing_chat, None);
                    service
                        .producers
                        .permissions
                        .borrow_mut()
                        .clear_chat(&closing_chat);
                }
                Ok(())
            },
            Some(writer),
        );
        self.producers
            .leases
            .borrow_mut()
            .insert(chat_id.into(), lease.clone());
        Ok(lease)
    }

    fn publication_pin(&self, chat_id: &str, key: &LedgerKey) -> LedgerResult<Rc<LedgerPin>> {
        let run_pin = self
            .producers
            .active_runs
            .borrow()
            .get(chat_id)
            .map(|run| run.pin.clone());
        match run_pin {
            Some(pin) => Ok(pin),
            None => Ok(Rc::new(self.pin_installed(key)?)),
        }
    }

    pub fn close_producer(&self, chat_id: &str) -> LedgerResult<()> {
        let lease = self.producers.leases.borrow().get(chat_id).cloned();
        lease.map_or(Ok(()), |lease| lease.close())
    }

    pub fn begin_run(&self, chat_id: &str, run_id: Option<&str>) -> LedgerResult<String> {
        let run_id = run_id.map_or_else(|| (self.producers.create_run_id)(), str::to_owned);
        if run_id.is_empty() {
            return Err(type_error("Run ID is required"));
        }
        if !self.producers.leases.borrow().contains_key(chat_id) {
            return Err(TranscriptSinkClosedError.into());
        }
        let mut active = self.producers.active_runs.borrow_mut();
        if active.contains_key(chat_id) {
            return Err(type_error(format!(
                "Transcript run is already active for {chat_id}"
            )));
        }
        let pin = Rc::new(self.pin_installed(&self.capture_chat_key(chat_id)?)?);
        self.producers.permissions.borrow_mut().clear_chat(chat_id);
        active.insert(
            chat_id.into(),
            ActiveRun {
                id: run_id.clone(),
                pin,
                managed: false,
            },
        );
        drop(active);
        for listener in self.producers.run_started.iter_live() {
            listener(chat_id);
        }
        Ok(run_id)
    }

    pub fn mark_managed_run(&self, chat_id: &str, run_id: &str) -> LedgerResult<()> {
        let mut active = self.producers.active_runs.borrow_mut();
        let run = active
            .get_mut(chat_id)
            .filter(|run| run.id == run_id)
            .ok_or_else(|| type_error("Expected the active managed transcript run"))?;
        run.managed = true;
        Ok(())
    }

    pub fn active_run_id(&self, chat_id: &str) -> Option<String> {
        self.producers
            .active_runs
            .borrow()
            .get(chat_id)
            .map(|run| run.id.clone())
    }

    pub(super) fn active_run_pin(&self, chat_id: &str, run_id: &str) -> Option<Rc<LedgerPin>> {
        self.producers
            .active_runs
            .borrow()
            .get(chat_id)
            .filter(|run| run.id == run_id)
            .map(|run| run.pin.clone())
    }

    pub fn is_run_active(&self, chat_id: &str, expected_run: Option<&str>) -> bool {
        self.producers
            .active_runs
            .borrow()
            .get(chat_id)
            .is_some_and(|run| expected_run.is_none_or(|expected| expected == run.id))
    }

    pub fn active_chat_ids(&self) -> Vec<String> {
        self.producers
            .active_runs
            .borrow()
            .keys()
            .cloned()
            .collect()
    }

    pub fn interrupt_run(&self, chat_id: &str) -> LedgerResult<Option<LedgerRow>> {
        self.take_active_run(chat_id, None)
            .map(|run| {
                in_ledger_callback(|| {
                    self.append_run_end(
                        chat_id,
                        &run.id,
                        TerminalFact::core(RunOutcome::Interrupted, None),
                    )
                })
            })
            .transpose()
    }

    pub fn fail_run(
        &self,
        chat_id: &str,
        run_id: &str,
        error: Option<AgentRunFailureDetail>,
    ) -> LedgerResult<Option<LedgerRow>> {
        let Some(run) = self.take_active_run(chat_id, Some(run_id)) else {
            return Ok(None);
        };
        in_ledger_callback(|| {
            self.append_run_end(
                chat_id,
                &run.id,
                TerminalFact::core(RunOutcome::Failed, error),
            )
        })
        .map(Some)
    }

    pub(super) fn take_active_run(
        &self,
        chat_id: &str,
        expected_run: Option<&str>,
    ) -> Option<ActiveRun> {
        let mut active = self.producers.active_runs.borrow_mut();
        if expected_run.is_some_and(|id| active.get(chat_id).is_none_or(|run| run.id != id)) {
            return None;
        }
        let removed = active.shift_remove(chat_id)?;
        drop(active);
        for listener in self.producers.run_removed.iter_live() {
            listener();
        }
        Some(removed)
    }

    fn current_producer(&self, chat_id: &str, lease: &ProducerLease) -> bool {
        self.producers
            .leases
            .borrow()
            .get(chat_id)
            .is_some_and(|current| std::ptr::eq(current.as_ref(), lease))
    }

    fn publish(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        owner_agent_id: &str,
        event: AgentProducerEvent,
        settled: &mut dyn FnMut(ProducerWrite),
    ) -> LedgerResult<()> {
        let commit = match event {
            AgentProducerEvent::Rows { rows } => {
                let (run, managed) = self
                    .producers
                    .active_runs
                    .borrow()
                    .get(chat_id)
                    .map(|run| (Some(run.id.clone()), run.managed))
                    .unwrap_or_default();
                let publication = if self.accepts_workflow_signals(chat_id, run.as_deref()) {
                    canonicalize_managed_producer_rows(rows)?
                } else {
                    canonicalize_garcon_producer_rows(rows)?
                };
                let rows = self.store.append(chat_id, view_id, &publication.drafts)?;
                let disposition = if rows.is_empty() {
                    ProducerWrite::NoOp
                } else {
                    ProducerWrite::Registered
                };
                let managed = managed || publication.emit_only;
                let notify_rows = |rows: Vec<LedgerRow>| {
                    if !rows.is_empty() {
                        self.notifications.notify(TranscriptCommitEvent::Rows {
                            chat_id: chat_id.into(),
                            view_id: view_id.clone(),
                            rows,
                            queued_input: false,
                        });
                    }
                };
                if managed || (publication.commands.is_empty() && publication.rejections.is_empty())
                {
                    notify_rows(rows.clone());
                    self.notify_provider_rows(
                        chat_id,
                        view_id,
                        run.as_deref(),
                        managed,
                        &rows,
                        &publication,
                    )?;
                    settled(disposition);
                    return Ok(());
                }
                notify_rows(rows.clone());
                self.notify_provider_rows(
                    chat_id,
                    view_id,
                    run.as_deref(),
                    managed,
                    &rows,
                    &publication,
                )?;
                settled(disposition);
                return dispatch_garcon_commands(
                    &publication,
                    chat_id,
                    view_id,
                    run.as_deref(),
                    &rows,
                    |command| (self.producers.command_sink)(command),
                );
            }
            AgentProducerEvent::Notice {
                run_id,
                content,
                title,
            } => {
                if !self.is_run_active(chat_id, Some(&run_id)) || trim(&content).is_empty() {
                    settled(ProducerWrite::NoOp);
                    return Ok(());
                }
                let at = to_iso_string(self.clock.now_ms())?;
                let detail = title.map_or_else(|| json!({}), |title| json!({"title": title}));
                let rows = self
                    .store
                    .append(chat_id, view_id, &[notice(&at, content, detail)])?;
                TranscriptCommitEvent::Rows {
                    chat_id: chat_id.into(),
                    view_id: view_id.clone(),
                    rows,
                    queued_input: false,
                }
            }
            AgentProducerEvent::Session { mut session } => {
                if session
                    .native_session
                    .as_ref()
                    .is_some_and(|native| native.owner_id != owner_agent_id)
                {
                    return Err(type_error(format!(
                        "Native session owner mismatch for {chat_id}"
                    )));
                }
                if session.native_seed_receipt.is_none()
                    && let Some(LedgerRowData::Session { detail: current }) =
                        self.store.current_session(chat_id)?.map(|row| row.data)
                    && current.agent_session_id == session.agent_session_id
                {
                    session
                        .native_seed_receipt
                        .clone_from(&current.native_seed_receipt);
                }
                let row =
                    self.append_one(chat_id, view_id, LedgerRowData::Session { detail: session })?;
                for listener in self.producers.session_listeners.iter_live() {
                    if let Err(error) = listener(TranscriptSessionCommitEvent {
                        chat_id,
                        view_id,
                        row: &row,
                    }) {
                        self.notifications.report_error(error);
                    }
                }
                TranscriptCommitEvent::Session {
                    chat_id: chat_id.into(),
                    view_id: view_id.clone(),
                    row: Box::new(row),
                }
            }
            AgentProducerEvent::Permission { run_id, permission } => {
                let (data, change) = provider_permission(permission)?;
                let row = self.append_one(chat_id, view_id, data)?;
                let active_run = self.active_run_id(chat_id);
                let run_id = self.producers.permissions.borrow_mut().apply(
                    chat_id,
                    view_id,
                    &run_id,
                    active_run.as_deref(),
                    change,
                );
                TranscriptCommitEvent::Permission {
                    chat_id: chat_id.into(),
                    view_id: view_id.clone(),
                    run_id,
                    row: Box::new(row),
                }
            }
            AgentProducerEvent::RunEnded {
                run_id,
                outcome,
                working_directory,
            } => {
                let Some(_run) = self.take_active_run(chat_id, Some(&run_id)) else {
                    settled(ProducerWrite::NoOp);
                    return Ok(());
                };
                let (outcome, error, final_response) = match outcome {
                    AgentRunOutcome::Finished { final_response } => (
                        RunOutcome::Finished,
                        None,
                        final_response.map(project_final_response),
                    ),
                    AgentRunOutcome::Failed { error } => (RunOutcome::Failed, error, None),
                    AgentRunOutcome::Interrupted => (RunOutcome::Interrupted, None, None),
                };
                self.append_run_end(
                    chat_id,
                    &run_id,
                    TerminalFact {
                        origin: RunOrigin::Provider,
                        outcome,
                        error,
                        final_response,
                        working_directory,
                    },
                )?;
                settled(ProducerWrite::Registered);
                return Ok(());
            }
        };
        self.notifications.notify(commit);
        settled(ProducerWrite::Registered);
        Ok(())
    }

    fn notify_provider_rows(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        run_id: Option<&str>,
        managed: bool,
        rows: &[LedgerRow],
        publication: &ProducerPublication,
    ) -> LedgerResult<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let event = ProviderRowsCommitEvent {
            chat_id,
            view_id,
            run_id,
            rows,
            workflow_signal_rejected: publication.workflow_signal_rejected,
            scripts: publication.committed_scripts(rows)?,
            legacy_commands: if managed {
                Vec::new()
            } else {
                publication.committed_legacy_commands(rows)?
            },
            managed,
            emit_only: publication.emit_only,
        };
        for listener in self.producers.provider_rows.iter_live() {
            if let Err(error) = listener(&event) {
                self.notifications.report_error(error);
            }
        }
        Ok(())
    }

    pub(super) fn append_one(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        data: LedgerRowData,
    ) -> LedgerResult<LedgerRow> {
        let draft = LedgerRowDraft {
            at: to_iso_string(self.clock.now_ms())?,
            provider_meta: None,
            data,
        };
        self.store
            .append(chat_id, view_id, &[draft])?
            .pop()
            .ok_or_else(|| LedgerError::Ledger("Committed transcript row is missing".into()).into())
    }

    fn append_run_end(
        &self,
        chat_id: &str,
        run_id: &str,
        fact: TerminalFact,
    ) -> LedgerResult<LedgerRow> {
        let commit = || -> LedgerResult<_> {
            let view_id = self
                .store
                .current_view(chat_id)?
                .ok_or_else(|| {
                    type_error(format!("Transcript view is not initialized for {chat_id}"))
                })?
                .view_id;
            let row = self.append_one(
                chat_id,
                &view_id,
                LedgerRowData::RunEnded {
                    origin: fact.origin,
                    outcome: fact.outcome,
                    error: fact.error,
                },
            )?;
            Ok((view_id, row))
        };
        let (view_id, row) = match commit() {
            Ok(result) => result,
            Err(failure) => {
                if is_fenced(failure.as_ref()) {
                    self.abandon_run(chat_id, run_id)?;
                }
                return Err(failure);
            }
        };
        self.producers
            .permissions
            .borrow_mut()
            .clear_run(chat_id, run_id);
        let run = TranscriptRunRef {
            chat_id: chat_id.into(),
            run_id: run_id.into(),
            terminal: Some(TranscriptRunTerminal {
                origin: fact.origin,
                outcome: fact.outcome,
                view_id: view_id.clone(),
                ordinal: row.ordinal,
            }),
        };
        for listener in self.producers.run_ended.iter_live() {
            listener(&run)?;
        }
        self.notifications.notify(TranscriptCommitEvent::RunEnded {
            chat_id: run.chat_id,
            view_id,
            run_id: run.run_id,
            row: Box::new(row.clone()),
            final_response: fact.final_response,
            working_directory: fact.working_directory,
        });
        Ok(row)
    }

    fn abandon_run(&self, chat_id: &str, run_id: &str) -> LedgerResult<()> {
        let controls = self
            .producers
            .permissions
            .borrow()
            .controls_for_run(chat_id, run_id);
        self.take_active_run(chat_id, None);
        self.close_producer(chat_id)?;
        let retired = self.producers.retired.clone();
        let listeners = self.producers.run_abandoned.clone();
        let notifications = self.notifications.clone();
        let run = Rc::new(TranscriptRunRef {
            chat_id: chat_id.into(),
            run_id: run_id.into(),
            terminal: None,
        });
        self.notifications.dispatch_later(async move {
            for control in &controls {
                for listener in retired.iter_live() {
                    if let Err(error) = listener(control) {
                        notifications.report_error(error);
                    }
                }
            }
            for listener in listeners.iter_live() {
                notifications.finish_work(listener(run.clone()));
            }
        });
        Ok(())
    }
}

fn type_error(message: impl Into<String>) -> Box<dyn std::error::Error> {
    NamedError {
        name: "TypeError".into(),
        message: message.into(),
        code: None,
    }
    .into()
}

fn is_fenced(error: &(dyn std::error::Error + 'static)) -> bool {
    matches!(error.downcast_ref(), Some(LedgerError::Fenced { .. }))
}

fn project_final_response(response: AgentFinalResponse) -> AgentFinalResponse {
    match response {
        AgentFinalResponse::LiteralText { .. } => response,
        AgentFinalResponse::Text { text } => {
            let message = ChatMessage::Assistant(AssistantMessage {
                timestamp: String::new(),
                content: text,
                questions: None,
            });
            if let ChatMessage::Assistant(assistant) = &message
                && let Some(frame) = extract_script(assistant)
            {
                return AgentFinalResponse::Text {
                    text: frame.final_text(),
                };
            }
            if let Some(projected) = extract_garcon_commands(&message) {
                return AgentFinalResponse::Text {
                    text: projected
                        .message
                        .map_or_else(String::new, |message| message.content),
                };
            }
            let ChatMessage::Assistant(message) = message else {
                unreachable!()
            };
            AgentFinalResponse::Text {
                text: message.content,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AgentFinalResponse, project_final_response};

    #[test]
    fn keeps_complete_literal_final_stdout_including_empty_output_and_garcon_envelopes() {
        for text in [
            "",
            "<garcon-get-chat-id />",
            "  output\n",
            "<garcon-script>return 1</garcon-script>",
        ] {
            let literal = AgentFinalResponse::LiteralText { text: text.into() };
            assert_eq!(project_final_response(literal.clone()), literal);
        }
        for (input, expected) in [
            (
                "Answer.\n<garcon-script>return 1</garcon-script>\nMore.",
                "Answer.\n\nMore.",
            ),
            (
                "Answer.\n<garcon-script>return 1</garcon-script>",
                "Answer.",
            ),
            ("<garcon-get-chat-id />", ""),
        ] {
            assert_eq!(
                project_final_response(AgentFinalResponse::Text { text: input.into() }),
                AgentFinalResponse::Text {
                    text: expected.into()
                }
            );
        }
    }
}
