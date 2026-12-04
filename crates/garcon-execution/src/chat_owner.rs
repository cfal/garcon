//! Local settlement of presentation row commands.

#[cfg(test)]
mod tests;

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    rc::Rc,
};

use async_trait::async_trait;
use garcon_base::{
    KeyedLock, domain_error::DomainError, keyed_lock::LockAborted, log::create_logger,
    panic_containment::contain_future, subscription::Subscription,
};
use garcon_chats::{
    agent_ownership_journal::AgentOwnershipJournal,
    chat_row_service::ChatRowAdmission,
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
    store::TranscriptReadSignal,
    view_reader::TranscriptViewAdoption,
};
use tokio::sync::oneshot;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::types::contained_result;

const CHAT_LIMIT: DataBudget = DataBudget {
    items: 8,
    bytes: 512 * 1024,
};
const WORKSPACE_LIMIT: DataBudget = DataBudget {
    items: 128,
    bytes: 8 * 1024 * 1024,
};
// Both ledgers generate 36-byte UUIDs; no caller-supplied view becomes current.
const CLI_ROW_VIEW_ID_MAX_BYTES: usize = 64;

pub struct ChatSupervisor {
    state: Rc<SupervisorState>,
    _registry_changes: Subscription,
}

struct SupervisorState {
    registry: Rc<ChatRegistry>,
    adoption: Rc<dyn TranscriptViewAdoption>,
    ownership: Rc<AgentOwnershipJournal>,
    // Temporary: this field goes away when the workflow lock moves upstream
    // (step 1A.2 of the ADR-017 amendment).
    mutation_lock: Rc<KeyedLock>,
    writer: LedgerWriter,
    incarnations: RefCell<HashMap<ChatId, ChatIncarnation>>,
    next_incarnation: Cell<u64>,
    next_slot_id: Cell<u64>,
    slots: RefCell<HashMap<ChatId, Rc<ChatSlot>>>,
    usage: Rc<Cell<DataBudget>>,
    shutdown: CancellationToken,
    tasks: TaskTracker,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ChatIncarnation(u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct SlotId(u64);

#[derive(Clone, Copy, Eq, PartialEq)]
enum SlotPhase {
    Active,
    Sealed,
}

struct ChatSlot {
    id: SlotId,
    data: RefCell<VecDeque<AppendChatRow>>,
    usage: Rc<Cell<DataBudget>>,
    phase: Cell<SlotPhase>,
}

impl ChatSlot {
    fn can_retire(&self) -> bool {
        self.phase.get() == SlotPhase::Active
            && self.data.borrow().is_empty()
            && self.usage.get().items == 0
    }
}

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
        }
    }
}

#[derive(Clone, Copy, Default)]
struct DataBudget {
    items: usize,
    bytes: usize,
}

impl DataBudget {
    fn admit(self, bytes: usize, limit: Self) -> Option<Self> {
        let next = Self {
            items: self.items + 1,
            bytes: self.bytes.checked_add(bytes)?,
        };
        (next.items <= limit.items && next.bytes <= limit.bytes).then_some(next)
    }

    fn release(self, bytes: usize) -> Self {
        Self {
            items: self.items - 1,
            bytes: self.bytes - bytes,
        }
    }
}

struct RowCredit {
    workspace: Rc<Cell<DataBudget>>,
    chat: Rc<Cell<DataBudget>>,
    bytes: usize,
}

impl Drop for RowCredit {
    fn drop(&mut self) {
        self.chat.set(self.chat.get().release(self.bytes));
        self.workspace.set(self.workspace.get().release(self.bytes));
    }
}

impl SupervisorState {
    fn capture_incarnation(&self, chat_id: &ChatId) -> Result<ChatIncarnation, RowRefusal> {
        if self.shutdown.is_cancelled() {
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
        self.incarnations.borrow_mut().remove(chat_id);
        if let Some(slot) = self.slots.borrow_mut().remove(chat_id) {
            slot.phase.set(SlotPhase::Sealed);
        }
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
        adoption: Rc<dyn TranscriptViewAdoption>,
        ownership: Rc<AgentOwnershipJournal>,
        // Temporary: this argument goes away when the workflow lock moves upstream
        // (step 1A.2 of the ADR-017 amendment).
        mutation_lock: Rc<KeyedLock>,
        writer: LedgerWriter,
    ) -> Self {
        let state = Rc::new(SupervisorState {
            registry,
            adoption,
            ownership,
            mutation_lock,
            writer,
            incarnations: RefCell::default(),
            next_incarnation: Cell::default(),
            next_slot_id: Cell::default(),
            slots: RefCell::default(),
            usage: Rc::default(),
            shutdown: CancellationToken::new(),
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
        incarnation: ChatIncarnation,
        request_signal: &CancellationToken,
    ) -> Result<oneshot::Receiver<ExecutorResult<AddChatRowResponse>>, RowRefusal> {
        if self.state.shutdown.is_cancelled() {
            return Err(RowRefusal::ShuttingDown);
        }
        if request_signal.is_cancelled() {
            return Err(RowRefusal::Cancelled);
        }
        let chat_id = input.chat_id.clone();
        if !self.state.current(&chat_id, incarnation) {
            return Err(RowRefusal::NotFound);
        }
        let bytes = input.content.len() + input.title.as_ref().map_or(0, String::len);
        let workspace = self
            .state
            .usage
            .get()
            .admit(bytes, WORKSPACE_LIMIT)
            .ok_or(RowRefusal::Full)?;
        let existing = self.state.slots.borrow().get(&chat_id).cloned();
        let starting = existing.is_none();
        let slot = existing.unwrap_or_else(|| {
            Rc::new(ChatSlot {
                id: SlotId(allocate_id(&self.state.next_slot_id)),
                data: RefCell::default(),
                usage: Rc::default(),
                phase: Cell::new(SlotPhase::Active),
            })
        });
        if slot.phase.get() == SlotPhase::Sealed {
            return Err(RowRefusal::NotFound);
        }
        let chat = slot
            .usage
            .get()
            .admit(bytes, CHAT_LIMIT)
            .ok_or(RowRefusal::Full)?;
        self.state.usage.set(workspace);
        slot.usage.set(chat);
        let credit = RowCredit {
            workspace: self.state.usage.clone(),
            chat: slot.usage.clone(),
            bytes,
        };
        let (reply, waiter) = oneshot::channel();
        let meta = SettlementMeta {
            incarnation,
            operation_id: std::mem::take(&mut input.client_request_id),
            expected_view: std::mem::take(&mut input.transcript_view_id),
        };
        slot.data.borrow_mut().push_back(AppendChatRow {
            meta,
            input,
            reply,
            _credit: credit,
        });
        if starting {
            self.state
                .slots
                .borrow_mut()
                .insert(chat_id.clone(), slot.clone());
            let owner = ChatOwner {
                chat_id,
                supervisor: self.state.clone(),
                slot,
            };
            self.state.tasks.spawn_local(owner.run());
        }
        Ok(waiter)
    }

    pub fn seal(&self) {
        if self.state.shutdown.is_cancelled() {
            return;
        }
        self.state.shutdown.cancel();
        for (_, slot) in self.state.slots.take() {
            slot.phase.set(SlotPhase::Sealed);
        }
        self.state.tasks.close();
    }

    pub async fn seal_and_drain(&self) {
        self.seal();
        self.state.tasks.wait().await;
    }

    #[cfg(feature = "test-support")]
    pub fn pending_for_test(&self, chat: &ChatId) -> Option<(usize, usize)> {
        let slots = self.state.slots.borrow();
        let slot = slots.get(chat)?;
        let queued = slot.data.borrow().len();
        Some((queued, slot.usage.get().items - queued))
    }
}

#[async_trait(?Send)]
impl ChatRowAdmission for ChatSupervisor {
    async fn add_row(
        &self,
        input: AddChatRowRequest,
        cancellation: &CancellationToken,
    ) -> ExecutorResult<AddChatRowResponse> {
        let incarnation = self
            .state
            .capture_incarnation(&input.chat_id)
            .map_err(RowRefusal::error)?;
        let view = self
            .state
            .adoption
            .ensure(
                &input.chat_id,
                Some(TranscriptReadSignal::new(cancellation)),
            )
            .await?;
        if input.transcript_view_id.len() > CLI_ROW_VIEW_ID_MAX_BYTES {
            return Err(LedgerError::StaleView {
                chat_id: input.chat_id.to_string(),
                requested_view_id: input.transcript_view_id,
                current_view_id: view.view_id.to_string(),
            }
            .into());
        }
        let reply = self
            .offer(input, incarnation, cancellation)
            .map_err(RowRefusal::error)?;
        reply.await?
    }
}

impl ChatOwner {
    async fn run(self) {
        let logger = create_logger("chat-owner");
        loop {
            let next = self.slot.data.borrow_mut().pop_front();
            let Some(command) = next else {
                match self.slot.phase.get() {
                    SlotPhase::Active => {
                        assert!(
                            self.slot.can_retire(),
                            "an empty active row owner still holds work"
                        );
                        self.retire();
                    }
                    SlotPhase::Sealed => {}
                }
                return;
            };
            let AppendChatRow {
                meta,
                input,
                reply,
                _credit,
            } = command;
            let result = contained_result(
                &logger,
                "chat row settlement failed",
                contain_future("chat_owner.append_row", self.settle(meta, input)).await,
            );
            let _ = reply.send(result);
        }
    }

    fn retire(&self) {
        let mut slots = self.supervisor.slots.borrow_mut();
        self.slot.phase.set(SlotPhase::Sealed);
        if slots
            .get(&self.chat_id)
            .is_some_and(|slot| slot.id == self.slot.id)
        {
            slots.remove(&self.chat_id);
        }
    }

    async fn settle(
        &self,
        meta: SettlementMeta,
        input: AddChatRowRequest,
    ) -> ExecutorResult<AddChatRowResponse> {
        // Temporary: this acquisition and its shutdown cancellation go away before
        // any workflow holding the lock awaits the owner (step 1A.2 of the ADR-017 amendment).
        let key = format!("chat:{}", self.chat_id);
        self.supervisor
            .mutation_lock
            .run_exclusive(
                &key,
                || async { self.append(meta, input) },
                Some(&self.supervisor.shutdown),
            )
            .await
            .map_err(|_| RowRefusal::ShuttingDown.error())?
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

impl Drop for ChatOwner {
    fn drop(&mut self) {
        self.slot.data.borrow_mut().clear();
        if self.slot.can_retire() {
            self.retire();
        }
    }
}
