use std::{mem, rc::Rc};

use crate::{errors::LedgerError, sqlite_operations::LedgerResult};

use super::{LedgerKey, TranscriptLedgerStore};

impl TranscriptLedgerStore {
    pub async fn evict_if_idle(self: &Rc<Self>, _key: &LedgerKey) -> LedgerResult<()> {
        if self.uses_managed_residency() {
            return Err(
                LedgerError::Ledger("Managed ledger eviction is unavailable".into()).into(),
            );
        }
        Ok(())
    }

    pub fn close_chat(&self, chat_id: &str) -> LedgerResult<()> {
        self.activity_reads.retire(chat_id);
        self.staging.abandon(chat_id);
        let mut state = self.state.borrow_mut();
        let cache = &mut state.connections;
        let entry = cache
            .entries
            .shift_remove(chat_id)
            .or_else(|| cache.failed_close.shift_remove(chat_id));
        if let Some(entry) = entry {
            #[cfg(feature = "test-support")]
            cache.close_entry_observed(entry, crate::storage_gate::IoKind::ExplicitClose)?;
            #[cfg(not(feature = "test-support"))]
            cache.close_entry(entry)?;
        }
        Ok(())
    }

    pub fn close(&self) -> LedgerResult<()> {
        self.anchor_read_epoch.set(self.anchor_read_epoch.get() + 1);
        self.activity_reads.close();
        self.staging.abandon_all();
        let mut state = self.state.borrow_mut();
        let cache = &mut state.connections;
        let mut entries = mem::take(&mut cache.failed_close);
        entries.extend(mem::take(&mut cache.entries));
        let mut first_failure = None;
        for (_, entry) in entries {
            if let Err(error) = cache.close_entry(entry)
                && first_failure.is_none()
            {
                first_failure = Some(error);
            }
        }
        if cache.failed_close.is_empty() {
            cache.open_failures.clear();
            state.fences.clear();
        }
        first_failure.map_or(Ok(()), Err)
    }
}
