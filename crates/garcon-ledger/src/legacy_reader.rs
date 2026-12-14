use std::path::Path;

use rusqlite::Connection;

use crate::{
    codec::StoredLedgerRow,
    connection_entry::LedgerDatabase,
    connection_setup::{check_legacy_schema, load_views, open_read_only, validated_current_view},
    contracts::TranscriptView,
    directories::LedgerFormat,
    errors::LedgerError,
    sqlite_operations::{LedgerResult, as_error, next_ordinal},
    staging_views::read_bounded_stored_page,
};

pub struct LegacyLedgerReader {
    db: Connection,
    view: TranscriptView,
    after: u64,
    through: u64,
}

impl LegacyLedgerReader {
    pub fn open(path: &Path) -> LedgerResult<Option<Self>> {
        let db = open_read_only(path)?;
        let opened = (|| -> LedgerResult<Option<(TranscriptView, u64)>> {
            check_legacy_schema(&db)?;
            let Some(view) = validated_current_view(&load_views(&db)?)? else {
                return Ok(None);
            };
            let through = next_ordinal(
                LedgerDatabase::new(
                    &db,
                    LedgerFormat::Legacy,
                    &crate::blocks::BlockDecoder::default(),
                ),
                view.view_id.as_str(),
            )? - 1;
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
        let rows = read_contiguous_page(&self.db, &self.view, self.after, self.through)?;
        self.after += rows.len() as u64;
        Ok(Some(rows))
    }

    pub fn close(self) -> LedgerResult<()> {
        self.db.close().map_err(|(_, error)| as_error(error))
    }
}

pub(crate) fn read_contiguous_page(
    db: &Connection,
    view: &TranscriptView,
    after: u64,
    through: u64,
) -> LedgerResult<Vec<StoredLedgerRow>> {
    let page = read_bounded_stored_page(
        LedgerDatabase::new(
            db,
            LedgerFormat::Legacy,
            &crate::blocks::BlockDecoder::default(),
        ),
        &view.view_id,
        after,
        through,
    )?;
    if page.rows.is_empty() {
        return Err(
            LedgerError::Schema("Legacy transcript rows end before their head".into()).into(),
        );
    }
    for (ordinal, row) in (after + 1..).zip(&page.rows) {
        if row.ordinal.0 != ordinal as f64 {
            return Err(
                LedgerError::Schema("Legacy transcript rows are not contiguous".into()).into(),
            );
        }
    }
    Ok(page.rows)
}

#[cfg(test)]
mod tests;
