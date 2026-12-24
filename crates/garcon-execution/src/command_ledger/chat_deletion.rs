use std::rc::Rc;

use garcon_base::event_loop::microtask_hop;

use super::{
    CommandLedger, CommandLedgerDetail, CommandLedgerError, CommandLedgerRecord,
    InterruptionReason, turn_index_key,
};

pub struct ChatDeletionReceipts {
    marker: Rc<()>,
    keys: Vec<String>,
}

impl CommandLedger {
    pub fn begin_chat_deletion(&self, chat_id: &str) {
        self.state
            .borrow_mut()
            .pending_chat_deletions
            .insert(chat_id.to_owned());
    }

    pub async fn cancel_chat_deletion(&self, chat_id: &str) -> Result<(), CommandLedgerError> {
        if !self
            .state
            .borrow_mut()
            .pending_chat_deletions
            .shift_remove(chat_id)
        {
            return Ok(());
        }
        let mut cursor = 0;
        loop {
            let live = self.state.borrow().next_record(&mut cursor);
            let Some(live) = live else {
                return Ok(());
            };
            let (turn_id, reason) = {
                let mut record = live.borrow_mut();
                if self
                    .state
                    .borrow()
                    .captured_chat_deletion_receipts
                    .contains_key(&record.key)
                {
                    continue;
                }
                let Some(turn_id) = unpublished_turn(&record, chat_id).map(str::to_owned) else {
                    continue;
                };
                if record.interruption_reason() == Some(&InterruptionReason::ChatDeleted) {
                    record.set_detail(CommandLedgerDetail::InterruptionReason(Some(
                        InterruptionReason::UserStop,
                    )));
                }
                if !record.status.terminal() {
                    continue;
                }
                (turn_id, record.interruption_reason().copied())
            };
            let published = self.mark_public_terminal(chat_id, &turn_id, reason).await;
            microtask_hop().await;
            published?;
        }
    }

    pub fn capture_chat_deletion(&self, chat_id: &str) -> ChatDeletionReceipts {
        let mut state = self.state.borrow_mut();
        state.pending_chat_deletions.shift_remove(chat_id);
        let keys: Vec<_> = state
            .records
            .values()
            .filter_map(|(_, live)| {
                let record = live.borrow();
                let turn_id = unpublished_turn(&record, chat_id)?;
                (record.retained_private_terminal() != Some(&true)
                    && state
                        .turn_owner_index
                        .get(&turn_index_key(chat_id, turn_id))
                        == Some(&record.key)
                    && !state
                        .captured_chat_deletion_receipts
                        .contains_key(&record.key))
                .then(|| record.key.clone())
            })
            .collect();
        let marker = Rc::new(());
        for key in &keys {
            state
                .captured_chat_deletion_receipts
                .insert(key.clone(), marker.clone());
        }
        ChatDeletionReceipts { marker, keys }
    }

    pub fn settle_chat_deletion(
        &self,
        receipts: ChatDeletionReceipts,
    ) -> Result<(), CommandLedgerError> {
        let mut state = self.state.borrow_mut();
        for key in receipts.keys {
            if !state
                .captured_chat_deletion_receipts
                .get(&key)
                .is_some_and(|marker| Rc::ptr_eq(marker, &receipts.marker))
            {
                continue;
            }
            state.captured_chat_deletion_receipts.shift_remove(&key);
            if let Some(live) = state.live_record(&key) {
                self.publish_terminal(
                    &mut state,
                    &live,
                    Some(InterruptionReason::ChatDeleted),
                    false,
                )?;
            }
        }
        Ok(())
    }
}

fn unpublished_turn<'a>(record: &'a CommandLedgerRecord, chat_id: &str) -> Option<&'a str> {
    (record.chat_id == chat_id && record.public_terminal_at().is_none_or(String::is_empty))
        .then_some(record.turn_id.as_deref())
        .flatten()
        .filter(|turn| !turn.is_empty())
}
