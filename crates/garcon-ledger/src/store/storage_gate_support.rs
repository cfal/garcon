use garcon_js::path::native;

use super::{LedgerResult, TranscriptLedgerStore, validate_chat_directory_name};

impl TranscriptLedgerStore {
    pub fn hold_next_cold_open_for_test(
        &self,
        chat_id: &str,
    ) -> LedgerResult<crate::storage_gate::StorageIoHold> {
        self.hold_storage_io_for_test(chat_id, crate::storage_gate::IoKind::ColdOpen)
    }

    pub fn hold_next_physical_close_for_test(
        &self,
        chat_id: &str,
    ) -> LedgerResult<crate::storage_gate::StorageIoHold> {
        self.hold_storage_io_for_test(chat_id, crate::storage_gate::IoKind::PhysicalClose)
    }

    pub fn hold_next_trash_rename_for_test(
        &self,
        chat_id: &str,
    ) -> LedgerResult<crate::storage_gate::StorageIoHold> {
        self.hold_storage_io_for_test(chat_id, crate::storage_gate::IoKind::TrashRename)
    }

    pub fn hold_next_activity_between_pages_for_test(
        &self,
        chat_id: &str,
    ) -> LedgerResult<crate::storage_gate::StorageIoHold> {
        self.hold_storage_io_for_test(chat_id, crate::storage_gate::IoKind::ActivityBetweenPages)
    }

    pub fn hold_next_io_on_loop_for_test(
        &self,
        chat_id: &str,
        kind: crate::storage_gate::InlineIoKind,
    ) -> LedgerResult<crate::storage_gate::StorageIoHold> {
        let path = self.storage_io_path(chat_id, kind.io_kind())?;
        crate::storage_gate::hold_io_on_loop_for_test(kind, path)
    }

    fn hold_storage_io_for_test(
        &self,
        chat_id: &str,
        kind: crate::storage_gate::IoKind,
    ) -> LedgerResult<crate::storage_gate::StorageIoHold> {
        crate::storage_gate::hold_io_for_test(kind, self.storage_io_path(chat_id, kind)?)
    }

    fn storage_io_path(
        &self,
        chat_id: &str,
        kind: crate::storage_gate::IoKind,
    ) -> LedgerResult<std::path::PathBuf> {
        validate_chat_directory_name(chat_id)?;
        let state = self.state.borrow();
        let directory = native::join(&[&state.connections.root_directory, chat_id]);
        let path = match kind {
            crate::storage_gate::IoKind::TrashRename => directory,
            _ => crate::directories::resolve_ledger_file(&directory)?.path,
        };
        Ok(path.into())
    }

    pub fn cache_size_for_storage_gate(&self) -> usize {
        self.state.borrow().connections.cache_size
    }

    pub fn with_storage_gate_connection<T>(
        &self,
        chat_id: &str,
        work: impl FnOnce(&rusqlite::Connection) -> LedgerResult<T>,
    ) -> LedgerResult<T> {
        self.read(chat_id, |entry| work(&entry.db))
    }
}
