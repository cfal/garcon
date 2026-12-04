//! Per-chat settlement on the controller LocalSet.

mod producer;
mod row_workflow;
#[cfg(test)]
mod tests;
mod transition;

pub use producer::{
    OwnerStop, ProducerFailureSource, ProducerHook, ProducerHookKind, StopPosition, StopPositioned,
    TerminalReturn,
};
pub use row_workflow::ChatRowWorkflow;
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
};

use garcon_base::{
    domain_error::DomainError,
    keyed_lock::LockAborted,
    log::create_logger,
    panic_containment::{contain_sync, defer},
    subscription::Subscription,
};
use garcon_chats::{
    agent_ownership_journal::AgentOwnershipJournal,
    store::{ChatRegistry, RegistryEvent},
};
use garcon_contract::{
    chat_id::ChatId,
    chat_row_contracts::{
        AddChatRowRequest, AddChatRowResponse, AddChatRowStatus, ChatRowCommandType,
    },
    cli_presentation::is_cli_presentation,
    error_codes::ErrorCode,
};
use garcon_interface::resources::ExecutorResult;
use garcon_ledger::{
    contracts::{LedgerNoticeDetail, LedgerRowData, transcript_view_id},
    errors::LedgerError,
    service::{AppendChatRowInput, LedgerWriter},
};
use tokio::sync::{Notify, oneshot};
use tokio_util::task::TaskTracker;

use self::producer::{
    BoundProducer, ControlWork, LocalFrame, OwnerAttempt, RemoteFrame, StopCompletion,
};
use self::row_workflow::RowCredit;
use self::transition::{
    Command, Disposition, Effect, Identity, IdleDecision, Incarnation as ChatIncarnation, Payloads,
    Refusal, Settlement, SlotId, Ticket, Transition, TransitionError,
};
use crate::remote_producer_budget::{Credit, RemoteProducerBudget};
use crate::types::contained_result;

pub struct ChatSupervisor {
    state: Rc<SupervisorState>,
    _registry_changes: Subscription,
}

struct SupervisorState {
    registry: Rc<ChatRegistry>,
    ownership: Rc<AgentOwnershipJournal>,
    writer: LedgerWriter,
    incarnations: RefCell<HashMap<ChatId, ChatIncarnation>>,
    fenced_incarnations: RefCell<HashSet<ChatIncarnation>>,
    next_incarnation: Cell<u64>,
    next_slot_id: Cell<u64>,
    next_binding_epoch: Cell<u64>,
    next_turn_gen: Cell<u64>,
    slots: RefCell<HashMap<ChatId, Rc<ChatSlot>>>,
    remote_budget: Rc<RemoteProducerBudget<ChatIncarnation>>,
    #[cfg(feature = "test-support")]
    remote_charge_at_settlement: RefCell<Option<Vec<(ChatId, usize)>>>,
    next_link_gen: Cell<u64>,
    producer_ingress_sealed: Cell<bool>,
    sealed: Cell<bool>,
    tasks: TaskTracker,
}

struct OwnerPayloads;

impl Payloads for OwnerPayloads {
    type Row = Box<AppendChatRow>;
    type Inline = Box<LocalFrame>;
    type Remote = Box<RemoteFrame>;
    type RemoteCredit = Credit<ChatIncarnation>;
    type Control = ControlWork;
    type Stop = Rc<StopCompletion>;
}

struct ChatSlot {
    identity: Identity,
    order: RefCell<Transition<OwnerPayloads>>,
    wake: Notify,
    pumping: Cell<bool>,
    // These adapter payloads may lag; order is authoritative for binding and attempt liveness.
    producer: RefCell<Option<Rc<BoundProducer>>>,
    attempt: RefCell<Option<OwnerAttempt>>,
}

#[cfg(feature = "test-support")]
pub struct QueuedStopObservation {
    pub run_id: String,
    pub through: u64,
    pub marker: u64,
    pub disposed: u64,
    pub admission_closed: bool,
}

#[derive(Clone)]
struct ChatOwner {
    chat_id: ChatId,
    supervisor: Rc<SupervisorState>,
    slot: Rc<ChatSlot>,
}

struct AppendChatRow {
    meta: SettlementMeta,
    input: AddChatRowRequest,
    reply: oneshot::Sender<ExecutorResult<AddChatRowResponse>>,
    _credit: RowCredit,
}

struct SettlementMeta {
    incarnation: ChatIncarnation,
    operation_id: String,
    expected_view: String,
}

#[derive(Debug)]
enum RowRefusal {
    Cancelled,
    NotFound,
    Full,
    ShuttingDown,
    Fenced,
}

impl RowRefusal {
    fn error(self) -> Box<dyn std::error::Error> {
        match self {
            Self::Cancelled => Box::new(LockAborted),
            Self::NotFound => Box::new(DomainError::new(
                ErrorCode::SESSION_NOT_FOUND,
                "Session not found",
                404,
                false,
            )),
            Self::Full => Box::new(DomainError::new(
                ErrorCode::TRANSCRIPT_WORK_BUSY,
                "Too many pending chat row requests.",
                503,
                true,
            )),
            Self::ShuttingDown => Box::new(DomainError::new(
                ErrorCode::SERVER_SHUTTING_DOWN,
                "The server is shutting down",
                503,
                true,
            )),
            Self::Fenced => Box::new(DomainError::new(
                ErrorCode::TRANSCRIPT_UNAVAILABLE,
                "The transcript is unavailable",
                422,
                false,
            )),
        }
    }
}

impl From<Refusal> for RowRefusal {
    fn from(error: Refusal) -> Self {
        match error {
            Refusal::Fenced => Self::Fenced,
            Refusal::Sealed => Self::ShuttingDown,
            Refusal::DataFull => Self::Full,
            _ => Self::NotFound,
        }
    }
}

impl SupervisorState {
    fn capture_incarnation(&self, chat_id: &ChatId) -> Result<ChatIncarnation, RowRefusal> {
        if self.sealed.get() {
            return Err(RowRefusal::ShuttingDown);
        }
        if !self.registry.has_chat(chat_id) {
            return Err(RowRefusal::NotFound);
        }
        Ok(*self
            .incarnations
            .borrow_mut()
            .entry(chat_id.clone())
            .or_insert_with(|| ChatIncarnation(allocate_id(&self.next_incarnation))))
    }

    fn current(&self, chat_id: &ChatId, incarnation: ChatIncarnation) -> bool {
        self.incarnations.borrow().get(chat_id) == Some(&incarnation)
            && self.registry.has_chat(chat_id)
    }

    fn remove_chat(&self, chat_id: &ChatId) {
        if let Some(incarnation) = self.incarnations.borrow_mut().remove(chat_id) {
            self.fenced_incarnations.borrow_mut().remove(&incarnation);
        }
        let slot = self.slots.borrow_mut().remove(chat_id);
        if let Some(slot) = slot {
            slot.order.borrow_mut().fence(slot.identity);
            slot.wake.notify_one();
            let binding = slot.producer.borrow().clone();
            if let Some(binding) = binding {
                let _ = binding.lease.close();
            }
        }
    }

    fn retire_slot(&self, chat_id: &ChatId, slot: &ChatSlot) {
        let mut slots = self.slots.borrow_mut();
        if slots
            .get(chat_id)
            .is_some_and(|current| current.identity == slot.identity)
        {
            slots.remove(chat_id);
        }
    }

    fn owner(
        self: &Rc<Self>,
        chat_id: &ChatId,
        incarnation: ChatIncarnation,
    ) -> Result<ChatOwner, RowRefusal> {
        if self.sealed.get() {
            return Err(RowRefusal::ShuttingDown);
        }
        if !self.current(chat_id, incarnation) {
            return Err(RowRefusal::NotFound);
        }
        if self.fenced_incarnations.borrow().contains(&incarnation) {
            return Err(RowRefusal::Fenced);
        }
        let existing = self.slots.borrow().get(chat_id).cloned();
        if let Some(slot) = existing {
            return Ok(ChatOwner {
                chat_id: chat_id.clone(),
                supervisor: self.clone(),
                slot,
            });
        }
        let identity = Identity {
            incarnation,
            slot: SlotId(allocate_id(&self.next_slot_id)),
        };
        let slot = Rc::new(ChatSlot {
            identity,
            order: RefCell::new(Transition::new(identity)),
            wake: Notify::new(),
            pumping: Cell::default(),
            producer: RefCell::default(),
            attempt: RefCell::default(),
        });
        self.slots
            .borrow_mut()
            .insert(chat_id.clone(), slot.clone());
        let owner = ChatOwner {
            chat_id: chat_id.clone(),
            supervisor: self.clone(),
            slot,
        };
        self.tasks.spawn_local(owner.clone().run());
        Ok(owner)
    }
}

fn allocate_id(counter: &Cell<u64>) -> u64 {
    let next = counter
        .get()
        .checked_add(1)
        .expect("chat owner identity exhausted");
    counter.set(next);
    next
}

impl ChatSupervisor {
    pub fn new(
        registry: Rc<ChatRegistry>,
        ownership: Rc<AgentOwnershipJournal>,
        writer: LedgerWriter,
    ) -> Self {
        let state = Rc::new(SupervisorState {
            registry,
            ownership,
            writer,
            incarnations: RefCell::default(),
            fenced_incarnations: RefCell::default(),
            next_incarnation: Cell::default(),
            next_slot_id: Cell::default(),
            next_binding_epoch: Cell::default(),
            next_turn_gen: Cell::default(),
            slots: RefCell::default(),
            remote_budget: Rc::default(),
            #[cfg(feature = "test-support")]
            remote_charge_at_settlement: RefCell::new(None),
            next_link_gen: Cell::default(),
            producer_ingress_sealed: Cell::default(),
            sealed: Cell::default(),
            tasks: TaskTracker::new(),
        });
        let weak = Rc::downgrade(&state);
        let registry_changes = state.registry.subscribe(Rc::new(move |event| {
            if let RegistryEvent::ChatRemoved(chat, _) = event
                && let Some(state) = weak.upgrade()
            {
                state.remove_chat(chat);
            }
            Ok(())
        }));
        Self {
            state,
            _registry_changes: registry_changes,
        }
    }

    fn offer(
        &self,
        mut input: AddChatRowRequest,
        credit: RowCredit,
    ) -> Result<oneshot::Receiver<ExecutorResult<AddChatRowResponse>>, RowRefusal> {
        let chat_id = input.chat_id.clone();
        let incarnation = credit.incarnation();
        let owner = self.state.owner(&chat_id, incarnation)?;
        let (reply, waiter) = oneshot::channel();
        let meta = SettlementMeta {
            incarnation,
            operation_id: std::mem::take(&mut input.client_request_id),
            expected_view: std::mem::take(&mut input.transcript_view_id),
        };
        let offered = owner.slot.order.borrow_mut().offer_row(
            incarnation,
            Box::new(AppendChatRow {
                meta,
                input,
                reply,
                _credit: credit,
            }),
        );
        offered.map_err(|rejected| {
            drop(rejected.command);
            RowRefusal::from(rejected.reason)
        })?;
        owner.slot.wake.notify_one();
        Ok(waiter)
    }

    fn owners(&self) -> Vec<ChatOwner> {
        self.state
            .slots
            .borrow()
            .iter()
            .map(|(chat_id, slot)| ChatOwner {
                chat_id: chat_id.clone(),
                supervisor: self.state.clone(),
                slot: slot.clone(),
            })
            .collect()
    }

    pub fn seal_producer_ingress(&self) {
        // The sealed prefix still owns the run state. Drain it before
        // shutdown revokes any attempts that survived the timed work.
        for owner in self.queue_producer_seal() {
            owner.pump();
        }
    }

    fn queue_producer_seal(&self) -> Vec<ChatOwner> {
        if self.state.producer_ingress_sealed.replace(true) {
            return Vec::new();
        }
        let owners = self.owners();
        for owner in &owners {
            owner.seal_producer_ingress();
        }
        owners
    }

    #[cfg(feature = "test-support")]
    pub fn queue_producer_seal_for_test(&self) {
        self.queue_producer_seal();
    }

    #[cfg(feature = "test-support")]
    pub fn remote_credit_bytes_for_test(&self) -> usize {
        self.state.remote_budget.workspace_bytes_for_test()
    }

    #[cfg(feature = "test-support")]
    pub fn capture_remote_charge_at_settlement_for_test(&self) {
        self.state
            .remote_charge_at_settlement
            .replace(Some(Vec::new()));
    }

    #[cfg(feature = "test-support")]
    pub fn take_remote_charge_at_settlement_for_test(&self) -> Vec<(ChatId, usize)> {
        self.state.remote_charge_at_settlement.take().unwrap()
    }

    #[cfg(feature = "test-support")]
    pub fn producer_ingress_sealed_for_test(&self) -> bool {
        self.state.producer_ingress_sealed.get()
    }

    fn seal(&self) {
        if self.state.sealed.replace(true) {
            return;
        }
        self.seal_producer_ingress();
        for owner in self.owners() {
            owner.prepare_final_seal();
        }
        self.state.tasks.close();
    }

    pub async fn seal_and_drain(&self) {
        self.seal();
        self.state.tasks.wait().await;
    }

    #[cfg(feature = "test-support")]
    pub fn active_slots_for_test(&self) -> usize {
        self.state.slots.borrow().len()
    }

    #[cfg(feature = "test-support")]
    pub fn slot_liveness_probe_for_test(&self, chat: &ChatId) -> Option<Box<dyn Fn() -> bool>> {
        let slot = Rc::downgrade(self.state.slots.borrow().get(chat)?);
        Some(Box::new(move || slot.upgrade().is_some()))
    }

    #[cfg(feature = "test-support")]
    pub fn waiting_returns_for_test(&self, chat: &ChatId) -> usize {
        self.state
            .slots
            .borrow()
            .get(chat)
            .map_or(0, |slot| slot.order.borrow().waiting_returns_for_test())
    }

    #[cfg(feature = "test-support")]
    pub fn tracked_owner_tasks_for_test(&self) -> usize {
        self.state.tasks.len()
    }
}

impl ChatOwner {
    async fn run(self) {
        loop {
            self.pump();
            let idle = self.slot.order.borrow().idle_decision(self.slot.identity);
            match idle {
                IdleDecision::Retire | IdleDecision::Stale => {
                    self.retire();
                    return;
                }
                IdleDecision::Park => self.slot.wake.notified().await,
                IdleDecision::Drain => continue,
            }
        }
    }

    fn pump(&self) {
        if self.slot.pumping.replace(true) {
            return;
        }
        let _reset = defer(|| self.slot.pumping.set(false));
        loop {
            let next = self.slot.order.borrow_mut().start_next();
            let Some((ticket, command)) = next else {
                break;
            };
            if let Err(panic) =
                contain_sync("chat_owner.apply_one", || self.apply_one(ticket, command))
            {
                {
                    let mut order = self.slot.order.borrow_mut();
                    let _ = order.finish(ticket, Disposition::Unknown);
                    order.fence(self.slot.identity);
                }
                panic.log(&create_logger("chat-owner"), "owner command panicked");
                self.fence_writes();
            }
        }
    }

    fn apply_one(&self, ticket: Ticket, command: Command<OwnerPayloads>) {
        match command {
            Command::Row(row) => self.settle_row(ticket, *row),
            Command::Inline { frame, .. } => self.settle_frame(ticket, *frame),
            Command::Remote { frame, .. } => self.settle_remote(ticket, *frame),
            Command::Control { command, .. } => self.settle_control(ticket, command),
            Command::Stop { marker, completion } => self.settle_stop(marker, &completion),
        }
    }

    fn may_apply(&self, ticket: Ticket) -> bool {
        self.slot.order.borrow().may_apply(ticket) == Ok(true)
    }

    fn finish(&self, ticket: Ticket, disposition: Disposition) -> ExecutorResult<()> {
        self.finish_with(ticket, disposition, |_| Ok(()))
            .map(|_| ())
    }

    fn finish_with(
        &self,
        ticket: Ticket,
        disposition: Disposition,
        after_registration: impl FnOnce(&mut Transition<OwnerPayloads>) -> Result<(), TransitionError>,
    ) -> ExecutorResult<Settlement> {
        let result = {
            let mut order = self.slot.order.borrow_mut();
            (|| {
                if disposition == Disposition::Committed {
                    order.known_commit(ticket, Effect::Body)?;
                    order.registered(ticket, Effect::Body)?;
                    after_registration(&mut order)?;
                }
                order.finish(ticket, disposition)
            })()
        };
        let settlement = match result {
            Ok(settlement) => settlement,
            Err(error) => {
                let _ = self
                    .slot
                    .order
                    .borrow_mut()
                    .finish(ticket, Disposition::Unknown);
                self.fence_writes();
                return Err(
                    format!("Invalid owner settlement for {:?}: {error:?}", ticket.seq).into(),
                );
            }
        };
        if disposition == Disposition::Unknown {
            self.fence_writes();
        }
        Ok(settlement)
    }

    fn fenced_row(&self) -> Box<dyn std::error::Error> {
        if self
            .supervisor
            .current(&self.chat_id, self.slot.identity.incarnation)
        {
            RowRefusal::Fenced.error()
        } else {
            RowRefusal::NotFound.error()
        }
    }

    fn settle_row(&self, ticket: Ticket, command: AppendChatRow) {
        let AppendChatRow {
            meta,
            input,
            reply,
            _credit,
        } = command;
        let (disposition, result) = if self.may_apply(ticket) {
            match contain_sync("chat_owner.append_row", || self.append(meta, input)) {
                Ok(Ok(row)) => {
                    let disposition = if row.status == AddChatRowStatus::Appended {
                        Disposition::Committed
                    } else {
                        Disposition::NoOp
                    };
                    (disposition, Ok(row))
                }
                Ok(Err(error)) => (storage_failure(error.as_ref()), Err(error)),
                Err(panic) => (
                    Disposition::Unknown,
                    contained_result(
                        &create_logger("chat-owner"),
                        "chat row settlement failed",
                        Err(panic),
                    ),
                ),
            }
        } else {
            (Disposition::Fenced, Err(self.fenced_row()))
        };
        let settled = self.finish(ticket, disposition);
        drop(_credit);
        let _ = reply.send(settled.and(result));
    }

    fn retire(&self) {
        self.supervisor.retire_slot(&self.chat_id, &self.slot);
    }

    fn append(
        &self,
        meta: SettlementMeta,
        input: AddChatRowRequest,
    ) -> ExecutorResult<AddChatRowResponse> {
        let chat_id = self.chat_id.as_str();
        if !self.supervisor.current(&self.chat_id, meta.incarnation) {
            return Err(RowRefusal::NotFound.error());
        }
        if self.supervisor.ownership.has_pending(chat_id) {
            return Err(DomainError::new_ownership_transfer_pending().into());
        }
        let view_id = transcript_view_id(&meta.expected_view)?;
        let result = self.supervisor.writer.append_chat_row(
            chat_id,
            AppendChatRowInput {
                view_id: &view_id,
                client_message_id: &input.client_message_id,
                presentation: &input.presentation,
                format: input.format,
                disclosure: input.disclosure,
                title: input.title.as_deref(),
                content: &input.content,
            },
        )?;
        let LedgerRowData::Notice {
            detail: LedgerNoticeDetail::CliRow(detail),
            ..
        } = result.row.data
        else {
            unreachable!("chat row writer returned a non-CLI row");
        };
        let presentation = is_cli_presentation(detail.presentation.as_value())
            .expect("validated CLI row presentation");
        Ok(AddChatRowResponse {
            success: true,
            command_type: ChatRowCommandType::ChatRowAdd,
            client_request_id: meta.operation_id,
            client_message_id: input.client_message_id,
            chat_id: chat_id.into(),
            transcript_view_id: result.row.view_id.to_string(),
            ordinal: result.row.ordinal,
            presentation,
            format: detail.format,
            disclosure: detail.disclosure,
            status: if result.inserted {
                AddChatRowStatus::Appended
            } else {
                AddChatRowStatus::Duplicate
            },
            timestamp: result.row.at,
        })
    }
}

fn storage_failure(error: &(dyn std::error::Error + 'static)) -> Disposition {
    if matches!(
        error.downcast_ref::<LedgerError>(),
        Some(LedgerError::Fenced { .. })
    ) {
        Disposition::Unknown
    } else {
        Disposition::PreCommitFailure
    }
}
