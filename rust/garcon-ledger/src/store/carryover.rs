use rusqlite::params;

use super::{TranscriptLedgerStore, assert_current};
use crate::{
    codec::decode_stored_ledger_row,
    contracts::{LedgerNoticeDetail, LedgerRow, LedgerRowData, TranscriptViewId},
    sqlite_operations::{LedgerResult, as_error, bind_ordinal, read_stored_row},
};

impl TranscriptLedgerStore {
    pub(crate) fn find_carryover_notice(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        message: &str,
        detail: &LedgerNoticeDetail,
    ) -> LedgerResult<Option<LedgerRow>> {
        self.read(chat_id, |entry| {
            let current = assert_current(entry, view_id)?;
            let mut statement = entry
                .db
                .prepare_cached(
                    "SELECT view_id, ordinal, kind, at, client_message_id, payload_json
                 FROM transcript_rows
                 WHERE view_id = ? AND ordinal >= ? AND kind = 'notice'
                   AND json_extract(payload_json, '$.value.message') = ?
                 ORDER BY ordinal",
                )
                .map_err(as_error)?;
            let rows = statement
                .query_map(
                    params![
                        view_id.as_str(),
                        bind_ordinal(current.content_start_ordinal),
                        message
                    ],
                    read_stored_row,
                )
                .map_err(as_error)?;
            for row in rows {
                let row = decode_stored_ledger_row(&row.map_err(as_error)?)?;
                if let LedgerRowData::Notice {
                    detail: existing, ..
                } = &row.data
                    && existing == detail
                {
                    return Ok(Some(row));
                }
            }
            Ok(None)
        })
    }
}
