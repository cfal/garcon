use std::time::{Duration, Instant};

use garcon_base::log::Logger;

use super::LOGGER;

const ALWAYS_LOG_BYTES: u64 = 1024 * 1024;
const LOG_EVERY_CHATS: u64 = 25;
const LOG_INTERVAL: Duration = Duration::from_secs(30);
const LARGE_ON_DEMAND_BYTES: u64 = 128 * 1024 * 1024;

pub(crate) fn large_on_demand(chat_id: &str, source_bytes: u64) -> Option<String> {
    (source_bytes >= LARGE_ON_DEMAND_BYTES).then(|| {
        format!(
            "On-demand migration of chat {chat_id} covers a {} MiB legacy ledger; its first write waits until the migration finishes",
            source_bytes / (1024 * 1024)
        )
    })
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MigrationProgress {
    pub total: u64,
    pub migrated: u64,
    pub skipped: u64,
    pub failed: u64,
    pub freed_bytes: u64,
    pub announced: bool,
    last_logged: Option<Instant>,
    unlogged: u64,
}

pub(crate) struct MigratedChat<'a> {
    pub chat_id: &'a str,
    pub rows: u64,
    pub before_bytes: u64,
    pub after_bytes: u64,
    pub legacy_retired: bool,
}

impl MigrationProgress {
    pub(crate) fn start(&mut self, remaining: u64) {
        if remaining > 0 && !self.announced {
            self.announced = true;
            LOGGER.info(&format!(
                "Starting background migration: {remaining} chats remaining"
            ));
        }
    }

    pub(crate) fn migrated(&mut self, chat: MigratedChat<'_>, left: u64) {
        self.migrated += 1;
        if chat.legacy_retired {
            self.freed_bytes += chat.before_bytes.saturating_sub(chat.after_bytes);
        }
        self.unlogged += 1;
        let now = Instant::now();
        if chat.before_bytes >= ALWAYS_LOG_BYTES
            || self.unlogged >= LOG_EVERY_CHATS
            || left == 0
            || self
                .last_logged
                .is_none_or(|last| now.duration_since(last) >= LOG_INTERVAL)
        {
            self.unlogged = 0;
            self.last_logged = Some(now);
            LOGGER.info(&format!(
                "{} of {} migrated ({left} left) -- chat {}: {} rows, {} -> {} (freed {})",
                self.migrated,
                self.total,
                chat.chat_id,
                chat.rows,
                mebibytes(chat.before_bytes),
                mebibytes(chat.after_bytes),
                mebibytes(self.freed_bytes)
            ));
        }
    }

    pub(crate) fn credit(&mut self, freed_bytes: u64) {
        self.freed_bytes += freed_bytes;
    }

    pub(crate) fn skipped(&mut self) {
        self.skipped += 1;
    }

    pub(crate) fn failed(&mut self, chat_id: &str, code: &str, left: u64) {
        self.failed += 1;
        LOGGER.error(&format!(
            "Failed chat {chat_id} ({code}); left legacy file untouched ({left} left)"
        ));
    }

    pub(crate) fn halted(&mut self, chat_id: &str, message: &str, counted: bool, abandoned: u64) {
        self.announced = false;
        self.failed += u64::from(counted);
        self.skipped += abandoned;
        LOGGER.error(&format!(
            "HALTED: parity mismatch on chat {chat_id}; left legacy file untouched ({abandoned} queued migrations skipped)"
        ));
        LOGGER.error(&format!(
            "Parity mismatch detail for chat {chat_id}: {message}"
        ));
    }

    pub(crate) fn complete(&mut self) {
        if !self.announced {
            return;
        }
        self.announced = false;
        LOGGER.info(&format!(
            "Complete: {} of {} migrated, {} skipped/deleted, {} failed, freed {} (0 left); stopping worker",
            self.migrated,
            self.total,
            self.skipped,
            self.failed,
            mebibytes(self.freed_bytes)
        ));
    }
}

pub(crate) fn mebibytes(bytes: u64) -> String {
    format!("{:.2} MiB", bytes as f64 / (1024.0 * 1024.0))
}
