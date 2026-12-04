use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use async_trait::async_trait;
use futures::FutureExt;
use garcon_base::KeyedLock;
use garcon_chats::chat_row_service::ChatRowAdmission;
use garcon_contract::chat_row_contracts::{AddChatRowRequest, AddChatRowResponse};
use garcon_interface::resources::ExecutorResult;
use garcon_ledger::{
    errors::LedgerError, store::TranscriptReadSignal, view_reader::TranscriptViewAdoption,
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use super::{ChatIncarnation, ChatSupervisor, RowRefusal};

pub(super) const CHAT_LIMIT: DataBudget = DataBudget {
    items: 8,
    bytes: 512 * 1024,
};
pub(super) const WORKSPACE_LIMIT: DataBudget = DataBudget {
    items: 128,
    bytes: 8 * 1024 * 1024,
};
// Both ledgers generate 36-byte UUIDs; no caller-supplied view becomes current.
pub(super) const CLI_ROW_VIEW_ID_MAX_BYTES: usize = 64;

pub struct ChatRowWorkflow {
    supervisor: Rc<ChatSupervisor>,
    adoption: Rc<dyn TranscriptViewAdoption>,
    mutation_lock: Rc<KeyedLock>,
    budgets: Rc<RefCell<CliRowBudgets>>,
    external_seal: CancellationToken,
    tasks: TaskTracker,
}

#[derive(Clone, Copy, Default)]
pub(super) struct DataBudget {
    pub(super) items: usize,
    pub(super) bytes: usize,
}

impl DataBudget {
    fn reserve(self, bytes: usize, limit: Self) -> Result<Self, RowRefusal> {
        let next = Self {
            items: self.items + 1,
            bytes: self.bytes.checked_add(bytes).ok_or(RowRefusal::Full)?,
        };
        if next.items > limit.items || next.bytes > limit.bytes {
            return Err(RowRefusal::Full);
        }
        Ok(next)
    }

    fn release(&mut self, bytes: usize) {
        self.items -= 1;
        self.bytes -= bytes;
    }
}

#[derive(Default)]
struct CliRowBudgets {
    chats: HashMap<ChatIncarnation, Rc<Cell<DataBudget>>>,
    workspace: DataBudget,
}

pub(super) struct RowCredit {
    budgets: Rc<RefCell<CliRowBudgets>>,
    chat: Rc<Cell<DataBudget>>,
    incarnation: ChatIncarnation,
    bytes: usize,
}

impl RowCredit {
    pub(super) fn incarnation(&self) -> ChatIncarnation {
        self.incarnation
    }
}

impl Drop for RowCredit {
    fn drop(&mut self) {
        let mut budgets = self.budgets.borrow_mut();
        let mut chat = self.chat.get();
        chat.release(self.bytes);
        self.chat.set(chat);
        if chat.items == 0 {
            budgets.chats.remove(&self.incarnation);
        }
        budgets.workspace.release(self.bytes);
    }
}

impl ChatRowWorkflow {
    pub fn new(
        supervisor: Rc<ChatSupervisor>,
        adoption: Rc<dyn TranscriptViewAdoption>,
        mutation_lock: Rc<KeyedLock>,
    ) -> Self {
        Self {
            supervisor,
            adoption,
            mutation_lock,
            budgets: Rc::default(),
            external_seal: CancellationToken::new(),
            tasks: TaskTracker::new(),
        }
    }

    pub fn seal_offers(&self) {
        self.external_seal.cancel();
        self.tasks.close();
    }

    pub async fn drain(&self) {
        self.tasks.wait().await;
    }

    pub async fn seal_and_drain(&self) {
        self.seal_offers();
        self.drain().await;
        self.supervisor.seal_and_drain().await;
    }

    fn check_offer(&self, cancellation: &CancellationToken) -> Result<(), RowRefusal> {
        if self.external_seal.is_cancelled() {
            return Err(RowRefusal::ShuttingDown);
        }
        if cancellation.is_cancelled() {
            return Err(RowRefusal::Cancelled);
        }
        Ok(())
    }

    fn precharge(
        &self,
        input: &AddChatRowRequest,
        incarnation: ChatIncarnation,
    ) -> Result<RowCredit, RowRefusal> {
        if !self.supervisor.state.current(&input.chat_id, incarnation) {
            return Err(RowRefusal::NotFound);
        }
        let bytes = input.content.len() + input.title.as_ref().map_or(0, String::len);
        let mut budgets = self.budgets.borrow_mut();
        let workspace = budgets.workspace.reserve(bytes, WORKSPACE_LIMIT)?;
        let current = budgets
            .chats
            .get(&incarnation)
            .map_or_else(DataBudget::default, |chat| chat.get());
        let next = current.reserve(bytes, CHAT_LIMIT)?;
        let chat = budgets.chats.entry(incarnation).or_default().clone();
        chat.set(next);
        budgets.workspace = workspace;
        Ok(RowCredit {
            budgets: self.budgets.clone(),
            chat,
            incarnation,
            bytes,
        })
    }

    #[cfg(feature = "test-support")]
    pub fn pending_for_test(&self, chat: &garcon_contract::chat_id::ChatId) -> (usize, usize) {
        let state = &self.supervisor.state;
        let charged = state
            .incarnations
            .borrow()
            .get(chat)
            .and_then(|incarnation| {
                self.budgets
                    .borrow()
                    .chats
                    .get(incarnation)
                    .map(|chat| chat.get())
            })
            .map_or(0, |usage| usage.items);
        let admitted = state
            .slots
            .borrow()
            .get(chat)
            .map_or(0, |slot| slot.order.borrow().pending_rows());
        (charged, admitted)
    }
}

#[async_trait(?Send)]
impl ChatRowAdmission for ChatRowWorkflow {
    async fn add_row(
        &self,
        input: AddChatRowRequest,
        cancellation: &CancellationToken,
    ) -> ExecutorResult<AddChatRowResponse> {
        self.check_offer(cancellation).map_err(RowRefusal::error)?;
        let incarnation = self
            .supervisor
            .state
            .capture_incarnation(&input.chat_id)
            .map_err(RowRefusal::error)?;
        let view = tokio::select! {
            biased;
            () = self.external_seal.cancelled() => return Err(RowRefusal::ShuttingDown.error()),
            () = cancellation.cancelled() => return Err(RowRefusal::Cancelled.error()),
            view = self.adoption.ensure(&input.chat_id, Some(TranscriptReadSignal::new(cancellation))) => view?,
        };
        self.check_offer(cancellation).map_err(RowRefusal::error)?;
        if input.transcript_view_id.len() > CLI_ROW_VIEW_ID_MAX_BYTES {
            return Err(LedgerError::StaleView {
                chat_id: input.chat_id.to_string(),
                requested_view_id: input.transcript_view_id,
                current_view_id: view.view_id.to_string(),
            }
            .into());
        }
        let credit = self
            .precharge(&input, incarnation)
            .map_err(RowRefusal::error)?;
        let signal = cancellation.child_token();
        let _cancel_wait_on_drop = signal.clone().drop_guard();
        let supervisor = self.supervisor.clone();
        let mutation_lock = self.mutation_lock.clone();
        let seal = self.external_seal.clone();
        let mut work = Box::pin(self.tasks.track_future(async move {
            let key = format!("chat:{}", input.chat_id);
            mutation_lock
                .run_exclusive_until(
                    &key,
                    || async {
                        let reply = supervisor.offer(input, credit).map_err(RowRefusal::error)?;
                        // Admission owns the credit. The workflow owns the key through disposition.
                        reply.await?
                    },
                    Some(&signal),
                    Some(&seal),
                )
                .await
                .map_err(|_| {
                    if seal.is_cancelled() {
                        RowRefusal::ShuttingDown
                    } else {
                        RowRefusal::Cancelled
                    }
                    .error()
                })?
        }));
        // Join the FIFO key on the offering poll, not on a later task poll.
        if let Some(result) = work.as_mut().now_or_never() {
            return result;
        }
        tokio::task::spawn_local(work).await?
    }
}

#[cfg(test)]
impl ChatRowWorkflow {
    pub(super) fn reserve_for_test(
        &self,
        input: &AddChatRowRequest,
        incarnation: ChatIncarnation,
    ) -> Result<RowCredit, RowRefusal> {
        self.precharge(input, incarnation)
    }

    pub(super) fn budget_for_test(&self, incarnation: Option<ChatIncarnation>) -> (usize, usize) {
        let budgets = self.budgets.borrow();
        let usage = match incarnation {
            Some(incarnation) => budgets
                .chats
                .get(&incarnation)
                .map_or_else(DataBudget::default, |chat| chat.get()),
            None => budgets.workspace,
        };
        (usage.items, usage.bytes)
    }

    pub(super) fn budget_count_for_test(&self) -> usize {
        self.budgets.borrow().chats.len()
    }
}
