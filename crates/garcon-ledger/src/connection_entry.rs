use std::{cell::RefCell, error::Error, path::PathBuf};

use rusqlite::Connection;

use crate::{
    blocking_store::LedgerKey,
    blocks::{BLOCK_MAX_PAYLOAD_BYTES, BLOCK_MAX_ROWS, BlockDecoder},
    contracts::TranscriptView,
    directories::LedgerFormat,
    input_composition::ResendCache,
    ledger_v4::{VACUUM_FREELIST_PAGES, ViewRows, freelist_pages, maintenance_snapshot},
    sqlite_operations::{SqliteError, StorageError},
};

#[derive(Debug)]
pub struct ViewRecord {
    pub view_id: String,
    pub status: String,
    pub created_at: String,
    pub content_start_ordinal: u64,
}

#[derive(Debug)]
pub enum ConnectionCloseAttempt {
    Closed {
        checkpoint_failure: Option<Box<dyn Error>>,
    },
    Failed {
        entry: Box<ConnectionEntry>,
        failure: SqliteError,
    },
}

#[derive(Debug)]
pub struct ConnectionEntry {
    pub chat_id: String,
    pub directory: String,
    pub db: Connection,
    pub format: LedgerFormat,
    pub current: Option<TranscriptView>,
    pub next_ordinal: u64,
    pub(crate) memory: Box<ConnectionMemory>,
}

#[derive(Debug, Clone, Copy)]
pub struct LedgerDatabase<'a> {
    pub db: &'a Connection,
    pub format: LedgerFormat,
    decoder: &'a BlockDecoder,
}

impl<'a> LedgerDatabase<'a> {
    pub fn new(db: &'a Connection, format: LedgerFormat, decoder: &'a BlockDecoder) -> Self {
        Self {
            db,
            format,
            decoder,
        }
    }

    pub(crate) fn view_rows<'b>(
        &'b self,
        view_id: &'b str,
    ) -> Result<Option<ViewRows<'b>>, StorageError> {
        ViewRows::open(self.db, view_id, self.decoder)
    }
}

impl ConnectionEntry {
    pub fn database(&self) -> LedgerDatabase<'_> {
        LedgerDatabase::new(&self.db, self.format, &self.memory.decoder)
    }

    pub fn database_path(&self) -> PathBuf {
        PathBuf::from(&self.directory).join(self.format.file_name())
    }

    pub(crate) fn refresh_freelist(&mut self) {
        if self.format != LedgerFormat::V4 {
            return;
        }
        if let Ok(pages) = freelist_pages(&self.db) {
            self.memory.maintenance.freelist_pages = pages;
        }
    }

    pub(crate) fn refresh_maintenance(&mut self) {
        if self.format != LedgerFormat::V4 {
            return;
        }
        let view = self.current.as_ref().map(|view| &view.view_id);
        if let Ok(snapshot) = maintenance_snapshot(&self.db, view) {
            let maintenance = &mut self.memory.maintenance;
            *maintenance = LedgerMaintenance {
                last_used: maintenance.last_used,
                suspended: maintenance.suspended,
                ..snapshot
            };
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct ConnectionMemory {
    pub decoder: BlockDecoder,
    pub resend: RefCell<ResendCache>,
    pub checkpoint_key: Option<LedgerKey>,
    pub commits_since_checkpoint: u32,
    pub bytes_since_checkpoint: usize,
    pub maintenance: LedgerMaintenance,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LedgerMaintenance {
    pub tail_rows: u64,
    pub tail_bytes: u64,
    pub freelist_pages: u64,
    pub recheck: bool,
    pub suspended: bool,
    pub last_used: Option<tokio::time::Instant>,
}

impl LedgerMaintenance {
    pub(crate) fn due(&self) -> bool {
        !self.suspended
            && (self.recheck
                || self.tail_rows >= BLOCK_MAX_ROWS as u64
                || self.tail_bytes >= BLOCK_MAX_PAYLOAD_BYTES as u64
                || self.freelist_pages > VACUUM_FREELIST_PAGES)
    }

    pub(crate) fn record_append(&mut self, rows: usize, bytes: usize) {
        self.tail_rows += rows as u64;
        self.tail_bytes += bytes as u64;
    }
}
