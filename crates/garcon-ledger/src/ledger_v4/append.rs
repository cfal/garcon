use rusqlite::{Connection, params};

use crate::{contracts::LedgerRowData, sqlite_operations::StorageError};

use super::{
    ViewSeq,
    facts::{RowFacts, record_provider_activity},
    require_view_seq,
};

#[derive(Clone, Copy)]
pub(crate) struct NewRow<'a> {
    pub kind: &'a str,
    pub at: &'a str,
    pub client_message_id: Option<&'a str>,
    pub payload_json: &'a str,
    pub data: &'a LedgerRowData,
}

pub(crate) struct TailInserter<'db> {
    db: &'db Connection,
    seq: ViewSeq,
    provider_activity: Option<(u64, String)>,
}

impl<'db> TailInserter<'db> {
    pub(crate) fn open(db: &'db Connection, view_id: &str) -> Result<Self, StorageError> {
        Ok(Self {
            db,
            seq: require_view_seq(db, view_id)?,
            provider_activity: None,
        })
    }

    pub(crate) fn insert(&mut self, ordinal: u64, row: NewRow<'_>) -> Result<(), StorageError> {
        let id = self.seq.row_id(ordinal)?;
        super::execute_cached(
            self.db,
            "INSERT INTO transcript_rows(
                   id, kind, at, client_message_id, payload_bytes, payload_json
                 ) VALUES (?, ?, ?, ?, ?, ?)",
            params![
                id,
                row.kind,
                row.at,
                row.client_message_id,
                row.payload_json.len() as i64,
                row.payload_json,
            ],
        )?;
        let facts = RowFacts::of(row.data, row.client_message_id);
        facts.record(self.db, self.seq, ordinal)?;
        if facts.provider_activity {
            self.provider_activity = Some((ordinal, row.at.to_owned()));
        }
        Ok(())
    }

    pub(crate) fn finish(self) -> Result<(), StorageError> {
        if let Some((ordinal, at)) = &self.provider_activity {
            record_provider_activity(self.db, self.seq, *ordinal, at)?;
        }
        Ok(())
    }
}
