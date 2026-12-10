use std::{cell::RefCell, error::Error, path::PathBuf};

use rusqlite::Connection;

use crate::{
    blocking_store::LedgerKey, contracts::TranscriptView, directories::LedgerFormat,
    input_composition::ResendCache, sqlite_operations::SqliteError,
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
}

impl ConnectionEntry {
    pub fn database(&self) -> LedgerDatabase<'_> {
        LedgerDatabase {
            db: &self.db,
            format: self.format,
        }
    }

    pub fn database_path(&self) -> PathBuf {
        PathBuf::from(&self.directory).join(self.format.file_name())
    }
}

#[derive(Debug, Default)]
pub(crate) struct ConnectionMemory {
    pub resend: RefCell<ResendCache>,
    pub checkpoint_key: Option<LedgerKey>,
    pub commits_since_checkpoint: u32,
    pub bytes_since_checkpoint: usize,
}
