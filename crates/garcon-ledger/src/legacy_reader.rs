use std::{path::Path, time::Duration};

use rusqlite::{Connection, OpenFlags, config::DbConfig};

use crate::{
    codec::StoredLedgerRow,
    connection_entry::LedgerDatabase,
    connection_setup::{check_legacy_schema, load_views, validated_current_view},
    contracts::TranscriptView,
    directories::LedgerFormat,
    errors::LedgerError,
    sqlite_operations::{LedgerResult, as_error, next_ordinal},
    staging_views::read_bounded_stored_page,
};

const LEGACY_BUSY_TIMEOUT: Duration = Duration::from_millis(5_000);

pub struct LegacyLedgerReader {
    db: Connection,
    view: TranscriptView,
    after: u64,
    through: u64,
}

impl LegacyLedgerReader {
    pub fn open(path: &Path) -> LedgerResult<Option<Self>> {
        let db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(as_error)?;
        let opened = (|| -> LedgerResult<Option<(TranscriptView, u64)>> {
            db.busy_timeout(LEGACY_BUSY_TIMEOUT).map_err(as_error)?;
            db.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
                .map_err(as_error)?;
            check_legacy_schema(&db)?;
            let Some(view) = validated_current_view(&load_views(&db)?)? else {
                return Ok(None);
            };
            let through = next_ordinal(legacy(&db), view.view_id.as_str())? - 1;
            Ok(Some((view, through)))
        })();
        match opened {
            Ok(Some((view, through))) => Ok(Some(Self {
                db,
                view,
                after: 0,
                through,
            })),
            Ok(None) => {
                db.close().map_err(|(_, error)| as_error(error))?;
                Ok(None)
            }
            Err(error) => {
                let _ = db.close();
                Err(error)
            }
        }
    }

    pub fn view(&self) -> &TranscriptView {
        &self.view
    }

    pub fn last_ordinal(&self) -> u64 {
        self.through
    }

    pub fn next_page(&mut self) -> LedgerResult<Option<Vec<StoredLedgerRow>>> {
        if self.after >= self.through {
            return Ok(None);
        }
        let page = read_bounded_stored_page(
            legacy(&self.db),
            &self.view.view_id,
            self.after,
            self.through,
        )?;
        for row in &page.rows {
            self.after += 1;
            if row.ordinal.0 != self.after as f64 {
                return Err(LedgerError::Schema(
                    "Legacy transcript rows are not contiguous".into(),
                )
                .into());
            }
        }
        if page.rows.is_empty() {
            return Err(
                LedgerError::Schema("Legacy transcript rows end before their head".into()).into(),
            );
        }
        Ok(Some(page.rows))
    }

    pub fn close(self) -> LedgerResult<()> {
        self.db.close().map_err(|(_, error)| as_error(error))
    }
}

fn legacy(db: &Connection) -> LedgerDatabase<'_> {
    LedgerDatabase {
        db,
        format: LedgerFormat::Legacy,
    }
}

#[cfg(test)]
mod tests;
