use std::{cell::RefCell, rc::Rc};

use garcon_base::{errors::NamedError, listener_set::ListenerSet, subscription::Subscription};
use garcon_contract::{
    chat_types::{AssistantMessage, ChatMessage},
    command_output::CommandWorkingDirectory,
    garcon_commands::extract_garcon_commands,
    transcript_notice_details::TranscriptNoticeDetail,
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
        GarconCommandDispatch, ProducerPublication, canonicalize_garcon_producer_rows,
        dispatch_garcon_commands,
    },
    garcon_command_request::notice,
    producer_lease::ProducerLease,
    sqlite_operations::LedgerResult,
};

use super::{
    LedgerWriter, TranscriptCommitEvent, TranscriptCommitWork, TranscriptLedgerService,
    TranscriptLedgerServiceOptions, TranscriptNoticeInput,
    permissions::{
        PermissionActionabilityChange, PermissionState, RetiredPermissionControl,
        provider_permission,
    },
};

pub type GarconCommandSink = dyn for<'a> Fn(GarconCommandDispatch<'a>) -> LedgerResult<()>;
pub type LedgerSyncListener<T> = dyn Fn(&T) -> LedgerResult<()>;
pub type SessionCommitListener =
    dyn for<'a> Fn(TranscriptSessionCommitEvent<'a>) -> LedgerResult<()>;
pub type RunAbandonedListener = dyn Fn(Rc<TranscriptRunRef>) -> TranscriptCommitWork;

pub struct TranscriptSessionCommitEvent<'a> {
    pub chat_id: &'a str,
    pub view_id: &'a TranscriptViewId,
    pub row: &'a LedgerRow,
}

#[derive(Debug, Clone)]
pub struct TranscriptRunRef {
    pub chat_id: String,
    pub run_id: String,
}

pub(super) struct ProducerState {
    pub(super) leases: RefCell<IndexMap<String, Rc<ProducerLease>>>,
    pub(super) active_runs: RefCell<IndexMap<String, String>>,
    pub(super) permissions: RefCell<PermissionState>,
    pub(super) retired: Rc<ListenerSet<LedgerSyncListener<RetiredPermissionControl>>>,
    pub(super) actionability: Rc<ListenerSet<LedgerSyncListener<PermissionActionabilityChange>>>,
    pub(super) session_listeners: Rc<ListenerSet<SessionCommitListener>>,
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
            permissions: RefCell::default(),
            retired: Rc::default(),
            actionability: Rc::default(),
            session_listeners: Rc::default(),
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

pub enum ProducerSettlement {
    NoOp,
    Registered(RegisteredProducer),
}

impl ProducerSettlement {
    fn registered(after: AfterProducerCommit) -> Self {
        Self::Registered(RegisteredProducer(after))
    }
}

pub struct RegisteredProducer(AfterProducerCommit);

impl RegisteredProducer {
    pub fn terminal_run(&self) -> Option<&str> {
        match &self.0 {
            AfterProducerCommit::RunEnded(run) => Some(&run.run_id),
            _ => None,
        }
    }
}

pub struct LedgerProducerTarget {
    chat_id: String,
    view_id: TranscriptViewId,
    owner_agent_id: String,
}

impl LedgerProducerTarget {
    pub fn view_id(&self) -> &TranscriptViewId {
        &self.view_id
    }
}

impl LedgerWriter {
    pub fn producer_target(
        &self,
        chat_id: &str,
        owner_agent_id: &str,
    ) -> LedgerResult<LedgerProducerTarget> {
        self.service.producer_target(chat_id, owner_agent_id)
    }

    pub fn attach_producer(&self, target: &LedgerProducerTarget, lease: Rc<ProducerLease>) {
        self.service
            .producers
            .leases
            .borrow_mut()
            .insert(target.chat_id.clone(), lease);
    }

    pub fn detach_producer(&self, target: &LedgerProducerTarget, lease: &ProducerLease) {
        self.service.detach_producer(&target.chat_id, lease);
    }

    pub fn register_producer_event(
        &self,
        target: &LedgerProducerTarget,
        event: AgentProducerEvent,
    ) -> LedgerResult<ProducerSettlement> {
        self.service.register_producer_event(
            &target.chat_id,
            &target.view_id,
            &target.owner_agent_id,
            event,
        )
    }

    pub fn after_producer_commit(&self, registered: RegisteredProducer) -> LedgerResult<()> {
        self.service.after_producer_commit(registered.0)
    }

    pub fn register_producer_gap(
        &self,
        target: &LedgerProducerTarget,
    ) -> LedgerResult<ProducerSettlement> {
        self.service
            .register_producer_gap(&target.chat_id, &target.view_id)?;
        Ok(ProducerSettlement::registered(AfterProducerCommit::None))
    }

    pub fn begin_producer_run(&self, chat_id: &str, run_id: &str) -> LedgerResult<String> {
        self.service.begin_run_inner(chat_id, Some(run_id))
    }

    pub fn register_core_terminal(
        &self,
        target: &LedgerProducerTarget,
        run_id: &str,
        outcome: RunOutcome,
        error: Option<AgentRunFailureDetail>,
    ) -> LedgerResult<ProducerSettlement> {
        if !self.service.is_run_active(&target.chat_id, Some(run_id)) {
            return Ok(ProducerSettlement::NoOp);
        }
        let (_, run) = self.service.register_run_end(
            &target.chat_id,
            &target.view_id,
            run_id,
            TerminalFact::core(outcome, error),
        )?;
        Ok(ProducerSettlement::registered(
            AfterProducerCommit::RunEnded(run),
        ))
    }

    pub fn discard_producer_run(&self, chat_id: &str, run_id: &str) {
        if self.service.is_run_active(chat_id, Some(run_id)) {
            self.service
                .producers
                .active_runs
                .borrow_mut()
                .shift_remove(chat_id);
            self.service
                .producers
                .permissions
                .borrow_mut()
                .clear_run(chat_id, run_id);
        }
    }

    pub fn abandon_producer_run(&self, chat_id: &str) -> LedgerResult<()> {
        self.service.abandon_active_run(chat_id)
    }
}

enum AfterProducerCommit {
    None,
    Commands {
        chat_id: String,
        view_id: TranscriptViewId,
        run_id: Option<String>,
        publication: ProducerPublication,
        rows: Vec<LedgerRow>,
    },
    Session {
        chat_id: String,
        view_id: TranscriptViewId,
        row: Box<LedgerRow>,
    },
    RunEnded(TranscriptRunRef),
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
    fn register_producer_gap(&self, chat_id: &str, view_id: &TranscriptViewId) -> LedgerResult<()> {
        self.append_notice(chat_id, view_id, TranscriptNoticeInput {
            title: Some("Output not delivered"),
            content: "Some agent output could not be delivered from the executor. Reload from native history after this turn finishes to recover it.",
            detail: Some(&TranscriptNoticeDetail::PublicationGap),
            at: None,
        })?;
        Ok(())
    }

    #[cfg(feature = "test-support")]
    pub fn publish_producer_gap_for_test(&self, chat_id: &str) -> LedgerResult<()> {
        if let Some(view) = self.store.current_view(chat_id)? {
            self.register_producer_gap(chat_id, &view.view_id)?;
        }
        Ok(())
    }
    pub fn subscribe_session_committed(&self, listener: Rc<SessionCommitListener>) -> Subscription {
        self.producers.session_listeners.subscribe_unique(listener)
    }

    pub fn subscribe_run_ended_committed(
        &self,
        listener: Rc<LedgerSyncListener<TranscriptRunRef>>,
    ) -> Subscription {
        self.producers.run_ended.subscribe_unique(listener)
    }

    pub fn subscribe_run_abandoned(&self, listener: Rc<RunAbandonedListener>) -> Subscription {
        self.producers.run_abandoned.subscribe_unique(listener)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn open_producer(
        self: &Rc<Self>,
        chat_id: &str,
        owner_agent_id: &str,
    ) -> LedgerResult<Rc<ProducerLease>> {
        let target = self.producer_target(chat_id, owner_agent_id)?;
        let weak = Rc::downgrade(self);
        let closing_service = weak.clone();
        let closing_chat = target.chat_id.clone();
        let lease = ProducerLease::new(
            move |lease, event| {
                let service = weak.upgrade().ok_or(TranscriptSinkClosedError)?;
                if !service.current_producer(&target.chat_id, lease) {
                    return Err(TranscriptSinkClosedError.into());
                }
                match service.publish(
                    &target.chat_id,
                    &target.view_id,
                    &target.owner_agent_id,
                    event,
                ) {
                    Err(error) if is_fenced(error.as_ref()) => {
                        if let Err(cleanup) = service.abandon_active_run(&target.chat_id) {
                            service.notifications.report_error(cleanup);
                        }
                        Err(error)
                    }
                    result => result,
                }
            },
            move |lease| {
                if let Some(service) = closing_service.upgrade() {
                    service.detach_producer(&closing_chat, lease);
                }
                Ok(())
            },
        );
        self.producers
            .leases
            .borrow_mut()
            .insert(chat_id.into(), lease.clone());
        Ok(lease)
    }

    fn producer_target(
        &self,
        chat_id: &str,
        owner_agent_id: &str,
    ) -> LedgerResult<LedgerProducerTarget> {
        if owner_agent_id.is_empty() {
            return Err(type_error("Producer owner agent ID is required"));
        }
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
        Ok(LedgerProducerTarget {
            chat_id: chat_id.into(),
            view_id,
            owner_agent_id: owner_agent_id.into(),
        })
    }

    fn detach_producer(&self, chat_id: &str, lease: &ProducerLease) {
        if self.current_producer(chat_id, lease) {
            self.producers.leases.borrow_mut().shift_remove(chat_id);
            self.producers
                .active_runs
                .borrow_mut()
                .shift_remove(chat_id);
            self.producers.permissions.borrow_mut().clear_chat(chat_id);
        }
    }

    pub fn close_producer(&self, chat_id: &str) -> LedgerResult<()> {
        let lease = self.producers.leases.borrow().get(chat_id).cloned();
        lease.map_or(Ok(()), |lease| lease.close())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn begin_run(&self, chat_id: &str, run_id: Option<&str>) -> LedgerResult<String> {
        self.begin_run_inner(chat_id, run_id)
    }

    fn begin_run_inner(&self, chat_id: &str, run_id: Option<&str>) -> LedgerResult<String> {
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
        self.producers.permissions.borrow_mut().clear_chat(chat_id);
        active.insert(chat_id.into(), run_id.clone());
        Ok(run_id)
    }

    pub fn active_run_id(&self, chat_id: &str) -> Option<String> {
        self.producers.active_runs.borrow().get(chat_id).cloned()
    }

    pub fn is_run_active(&self, chat_id: &str, expected_run: Option<&str>) -> bool {
        self.producers
            .active_runs
            .borrow()
            .get(chat_id)
            .is_some_and(|run_id| expected_run.is_none_or(|expected| expected == run_id))
    }

    pub fn active_chat_ids(&self) -> Vec<String> {
        self.producers
            .active_runs
            .borrow()
            .keys()
            .cloned()
            .collect()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn interrupt_run(&self, chat_id: &str) -> LedgerResult<Option<LedgerRow>> {
        let run_id = self.active_run_id(chat_id);
        run_id
            .map(|run_id| {
                self.append_run_end(
                    chat_id,
                    &run_id,
                    TerminalFact::core(RunOutcome::Interrupted, None),
                )
            })
            .transpose()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn fail_run(
        &self,
        chat_id: &str,
        run_id: &str,
        error: Option<AgentRunFailureDetail>,
    ) -> LedgerResult<Option<LedgerRow>> {
        if !self.is_run_active(chat_id, Some(run_id)) {
            return Ok(None);
        }
        self.append_run_end(
            chat_id,
            run_id,
            TerminalFact::core(RunOutcome::Failed, error),
        )
        .map(Some)
    }

    fn current_producer(&self, chat_id: &str, lease: &ProducerLease) -> bool {
        self.producers
            .leases
            .borrow()
            .get(chat_id)
            .is_some_and(|current| std::ptr::eq(current.as_ref(), lease))
    }

    #[cfg(any(test, feature = "test-support"))]
    fn publish(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        owner_agent_id: &str,
        event: AgentProducerEvent,
    ) -> LedgerResult<()> {
        match self.register_producer_event(chat_id, view_id, owner_agent_id, event)? {
            ProducerSettlement::NoOp => Ok(()),
            ProducerSettlement::Registered(after) => self.after_producer_commit(after.0),
        }
    }

    fn register_producer_event(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        owner_agent_id: &str,
        event: AgentProducerEvent,
    ) -> LedgerResult<ProducerSettlement> {
        let commit = match event {
            AgentProducerEvent::Rows { rows } => {
                let publication = canonicalize_garcon_producer_rows(rows)?;
                let rows = self
                    .store
                    .append_rows(chat_id, view_id, &publication.drafts)?;
                if rows.is_empty() {
                    return Ok(ProducerSettlement::NoOp);
                }
                let notify_rows = |rows: Vec<LedgerRow>| {
                    self.notifications.notify(TranscriptCommitEvent::Rows {
                        chat_id: chat_id.into(),
                        view_id: view_id.clone(),
                        rows,
                        queued_input: false,
                    });
                };
                if publication.commands.is_empty() && publication.rejections.is_empty() {
                    notify_rows(rows);
                    return Ok(ProducerSettlement::registered(AfterProducerCommit::None));
                }
                let run_id = self.active_run_id(chat_id);
                // A command can append and register its outcome synchronously.
                notify_rows(rows.clone());
                return Ok(ProducerSettlement::registered(
                    AfterProducerCommit::Commands {
                        chat_id: chat_id.into(),
                        view_id: view_id.clone(),
                        run_id,
                        publication,
                        rows,
                    },
                ));
            }
            AgentProducerEvent::Notice {
                run_id,
                content,
                title,
            } => {
                if !self.is_run_active(chat_id, Some(&run_id)) || trim(&content).is_empty() {
                    return Ok(ProducerSettlement::NoOp);
                }
                let at = to_iso_string(self.clock.now_ms())?;
                let detail = title.map_or_else(|| json!({}), |title| json!({"title": title}));
                let rows =
                    self.store
                        .append_rows(chat_id, view_id, &[notice(&at, content, detail)])?;
                TranscriptCommitEvent::Rows {
                    chat_id: chat_id.into(),
                    view_id: view_id.clone(),
                    rows,
                    queued_input: false,
                }
            }
            AgentProducerEvent::Session { session } => {
                if session
                    .native_session
                    .as_ref()
                    .is_some_and(|native| native.owner_id != owner_agent_id)
                {
                    return Err(type_error(format!(
                        "Native session owner mismatch for {chat_id}"
                    )));
                }
                let row =
                    self.append_one(chat_id, view_id, LedgerRowData::Session { detail: session })?;
                self.notifications.notify(TranscriptCommitEvent::Session {
                    chat_id: chat_id.into(),
                    view_id: view_id.clone(),
                    row: Box::new(row.clone()),
                });
                return Ok(ProducerSettlement::registered(
                    AfterProducerCommit::Session {
                        chat_id: chat_id.into(),
                        view_id: view_id.clone(),
                        row: Box::new(row),
                    },
                ));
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
                if !self.is_run_active(chat_id, Some(&run_id)) {
                    return Ok(ProducerSettlement::NoOp);
                }
                let (outcome, error, final_response) = match outcome {
                    AgentRunOutcome::Finished { final_response } => (
                        RunOutcome::Finished,
                        None,
                        final_response.map(project_final_response),
                    ),
                    AgentRunOutcome::Failed { error } => (RunOutcome::Failed, error, None),
                    AgentRunOutcome::Interrupted => (RunOutcome::Interrupted, None, None),
                };
                let (_, run) = self.register_run_end(
                    chat_id,
                    view_id,
                    &run_id,
                    TerminalFact {
                        origin: RunOrigin::Provider,
                        outcome,
                        error,
                        final_response,
                        working_directory,
                    },
                )?;
                return Ok(ProducerSettlement::registered(
                    AfterProducerCommit::RunEnded(run),
                ));
            }
        };
        self.notifications.notify(commit);
        Ok(ProducerSettlement::registered(AfterProducerCommit::None))
    }

    fn after_producer_commit(&self, after: AfterProducerCommit) -> LedgerResult<()> {
        match after {
            AfterProducerCommit::None => {}
            AfterProducerCommit::Commands {
                chat_id,
                view_id,
                run_id,
                publication,
                rows,
            } => {
                dispatch_garcon_commands(
                    &publication,
                    &chat_id,
                    &view_id,
                    run_id.as_deref(),
                    &rows,
                    |command| (self.producers.command_sink)(command),
                )?;
            }
            AfterProducerCommit::Session {
                chat_id,
                view_id,
                row,
            } => {
                for listener in self.producers.session_listeners.iter_live() {
                    if let Err(error) = listener(TranscriptSessionCommitEvent {
                        chat_id: &chat_id,
                        view_id: &view_id,
                        row: &row,
                    }) {
                        self.notifications.report_error(error);
                    }
                }
            }
            AfterProducerCommit::RunEnded(run) => {
                for listener in self.producers.run_ended.iter_live() {
                    listener(&run)?;
                }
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
            .append_rows(chat_id, view_id, &[draft])?
            .pop()
            .ok_or_else(|| LedgerError::Ledger("Committed transcript row is missing".into()).into())
    }

    #[cfg(any(test, feature = "test-support"))]
    fn append_run_end(
        &self,
        chat_id: &str,
        run_id: &str,
        fact: TerminalFact,
    ) -> LedgerResult<LedgerRow> {
        let view = self.store.current_view(chat_id)?.ok_or_else(|| {
            type_error(format!("Transcript view is not initialized for {chat_id}"))
        })?;
        let (row, run) = self.register_run_end(chat_id, &view.view_id, run_id, fact)?;
        self.after_producer_commit(AfterProducerCommit::RunEnded(run))?;
        Ok(row)
    }

    fn register_run_end(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        run_id: &str,
        fact: TerminalFact,
    ) -> LedgerResult<(LedgerRow, TranscriptRunRef)> {
        let committed = self.append_one(
            chat_id,
            view_id,
            LedgerRowData::RunEnded {
                origin: fact.origin,
                outcome: fact.outcome,
                error: fact.error,
            },
        );
        let row = match committed {
            Ok(result) => result,
            Err(failure) => {
                if is_fenced(failure.as_ref())
                    && let Err(cleanup) = self.abandon_run(chat_id, run_id)
                {
                    self.notifications.report_error(cleanup);
                }
                return Err(failure);
            }
        };
        self.producers
            .active_runs
            .borrow_mut()
            .shift_remove(chat_id);
        self.producers
            .permissions
            .borrow_mut()
            .clear_run(chat_id, run_id);
        let run = TranscriptRunRef {
            chat_id: chat_id.into(),
            run_id: run_id.into(),
        };
        self.notifications.notify(TranscriptCommitEvent::RunEnded {
            chat_id: run.chat_id.clone(),
            view_id: view_id.clone(),
            run_id: run.run_id.clone(),
            row: Box::new(row.clone()),
            final_response: fact.final_response,
            working_directory: fact.working_directory,
        });
        Ok((row, run))
    }

    fn abandon_active_run(&self, chat_id: &str) -> LedgerResult<()> {
        self.active_run_id(chat_id)
            .map_or(Ok(()), |run_id| self.abandon_run(chat_id, &run_id))
    }

    fn abandon_run(&self, chat_id: &str, run_id: &str) -> LedgerResult<()> {
        let controls = self
            .producers
            .permissions
            .borrow()
            .controls_for_run(chat_id, run_id);
        self.producers
            .active_runs
            .borrow_mut()
            .shift_remove(chat_id);
        let closed = self.close_producer(chat_id);
        let retired = self.producers.retired.clone();
        let listeners = self.producers.run_abandoned.clone();
        let notifications = self.notifications.clone();
        let run = Rc::new(TranscriptRunRef {
            chat_id: chat_id.into(),
            run_id: run_id.into(),
        });
        // Prior commits reach their fanout before storage-failure lifecycle state.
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
        closed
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
            if let Some(projected) = extract_garcon_commands(&message) {
                return AgentFinalResponse::Text {
                    text: projected
                        .message
                        .map_or_else(String::new, |message| message.content),
                };
            }
            // INFALLIBLE: the message was just assembled as an assistant message.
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
        for text in ["", "<garcon-get-chat-id />", "  output\n"] {
            let literal = AgentFinalResponse::LiteralText { text: text.into() };
            assert_eq!(project_final_response(literal.clone()), literal);
        }
        assert_eq!(
            project_final_response(AgentFinalResponse::Text {
                text: "<garcon-get-chat-id />".into(),
            }),
            AgentFinalResponse::Text {
                text: String::new(),
            },
        );
    }
}
