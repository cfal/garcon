use std::{collections::HashSet, ops::ControlFlow};

use rusqlite::{Connection, params};
use serde_json::Value;

use crate::{
    codec::{
        EncodedLedgerDraft, StoredLedgerRow, decode_stored_ledger_row, encode_draft_for_staging,
        materialize_staged_row,
    },
    connection_entry::LedgerDatabase,
    contracts::{LedgerRow, LedgerRowDraft, TranscriptViewId},
    directories::LedgerFormat,
    errors::{LedgerCodecError, LedgerError},
    ledger_v4::{NewRow, TailInserter},
    sqlite_operations::{LedgerResult, StorageError, as_error, bind_ordinal, read_stored_row},
};

mod managed_batch;
mod state;
pub(crate) use managed_batch::{Batches, delete_staging_batch};
pub(crate) use state::{StagingAbandoned, StagingViews, warn_staging_cleanup_deferred};

const BULK_READ_ROWS: usize = 1000;
const BULK_READ_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug)]
pub enum DraftError {
    Codec(LedgerCodecError),
    Ledger(LedgerError),
}

impl From<DraftError> for Box<dyn std::error::Error> {
    fn from(error: DraftError) -> Self {
        match error {
            DraftError::Codec(error) => error.into(),
            DraftError::Ledger(error) => error.into(),
        }
    }
}

pub struct EncodedDraft<'a> {
    pub draft: &'a LedgerRowDraft,
    pub encoded: EncodedLedgerDraft,
    user_input: Option<Value>,
}

impl EncodedDraft<'_> {
    fn materialize(
        &self,
        view: &TranscriptViewId,
        ordinal: u64,
    ) -> Result<LedgerRow, LedgerCodecError> {
        materialize_staged_row(
            view,
            ordinal,
            self.draft,
            &self.encoded,
            self.user_input.as_ref(),
        )
    }
}

pub(crate) fn encoded_payload_bytes(rows: &[EncodedDraft<'_>]) -> usize {
    rows.iter().map(|row| row.encoded.payload_json.len()).sum()
}

pub fn encode_drafts(drafts: &[LedgerRowDraft]) -> Result<Vec<EncodedDraft<'_>>, DraftError> {
    let mut client_message_ids = HashSet::new();
    drafts
        .iter()
        .map(|draft| encode_draft(draft, &mut client_message_ids))
        .collect()
}

fn encode_draft<'a>(
    draft: &'a LedgerRowDraft,
    client_message_ids: &mut HashSet<String>,
) -> Result<EncodedDraft<'a>, DraftError> {
    let (encoded, user_input) = encode_draft_for_staging(draft).map_err(DraftError::Codec)?;
    if let Some(id) = &encoded.client_message_id
        && !id.is_empty()
        && !client_message_ids.insert(id.clone())
    {
        return Err(DraftError::Ledger(LedgerError::Schema(
            "Transcript view contains duplicate client message IDs".into(),
        )));
    }
    Ok(EncodedDraft {
        draft,
        encoded,
        user_input,
    })
}

pub fn materialize_rows(
    view_id: &TranscriptViewId,
    rows: &[EncodedDraft<'_>],
    first_ordinal: u64,
) -> Result<Vec<LedgerRow>, LedgerCodecError> {
    rows.iter()
        .enumerate()
        .map(|(index, row)| row.materialize(view_id, first_ordinal + index as u64))
        .collect()
}

pub fn insert_encoded_rows(
    database: LedgerDatabase<'_>,
    view_id: &TranscriptViewId,
    rows: &[EncodedDraft<'_>],
    first_ordinal: u64,
) -> LedgerResult<()> {
    insert_rows(
        database,
        view_id,
        rows.iter().map(|row| NewRow {
            kind: row.draft.data.kind(),
            at: row.draft.at.as_str(),
            client_message_id: row.encoded.client_message_id.as_deref(),
            payload_json: &row.encoded.payload_json,
            data: &row.draft.data,
        }),
        first_ordinal,
    )
}

pub(crate) fn require_writable_format(database: LedgerDatabase<'_>) -> LedgerResult<()> {
    if database.format == LedgerFormat::Legacy {
        return Err(LedgerError::Schema("Legacy transcript ledgers are read-only".into()).into());
    }
    Ok(())
}

fn insert_rows<'a>(
    database: LedgerDatabase<'_>,
    view_id: &TranscriptViewId,
    rows: impl ExactSizeIterator<Item = NewRow<'a>>,
    first_ordinal: u64,
) -> LedgerResult<()> {
    require_writable_format(database)?;
    #[cfg(feature = "test-support")]
    let mut timing = None;
    #[cfg(feature = "test-support")]
    let has_second_row = rows.len() > 1;
    let mut inserter = TailInserter::open(database.db, view_id.as_str())?;
    for (index, row) in rows.enumerate() {
        inserter.insert(first_ordinal + index as u64, row)?;
        #[cfg(feature = "test-support")]
        if index == 0 && has_second_row {
            timing = Some(crate::storage_gate::enter_db_io(
                crate::storage_gate::IoKind::BulkStage,
                database.db,
            ));
        }
    }
    #[cfg(feature = "test-support")]
    if let Some(timing) = timing {
        timing.finish(true);
    }
    inserter.finish().map_err(Into::into)
}

pub(crate) fn promote_staging_view(
    db: &Connection,
    view_id: &TranscriptViewId,
) -> Result<(), StorageError> {
    let changes = db.prepare_cached("UPDATE transcript_views SET status = 'current' WHERE status = 'staging' AND view_id = ?")
        .and_then(|mut statement| statement.execute([view_id.as_str()])).map_err(StorageError::sqlite)?;
    if changes != 1 {
        return Err(LedgerError::Schema("Transcript staging promotion failed".into()).into());
    }
    Ok(())
}

#[derive(Debug)]
pub(crate) struct BoundedPage<Row> {
    pub rows: Vec<Row>,
    pub exhausted: bool,
}

pub(crate) fn read_bounded_page(
    database: LedgerDatabase<'_>,
    view_id: &TranscriptViewId,
    after_ordinal: u64,
    through_ordinal: u64,
) -> LedgerResult<BoundedPage<LedgerRow>> {
    let page = read_bounded_stored_page(database, view_id, after_ordinal, through_ordinal)?;
    let rows = page
        .rows
        .iter()
        .map(decode_stored_ledger_row)
        .collect::<Result<_, _>>()?;
    Ok(BoundedPage {
        rows,
        exhausted: page.exhausted,
    })
}

pub(crate) fn read_bounded_stored_page(
    database: LedgerDatabase<'_>,
    view_id: &TranscriptViewId,
    after_ordinal: u64,
    through_ordinal: u64,
) -> LedgerResult<BoundedPage<StoredLedgerRow>> {
    let mut page = BoundedPageBuilder::default();
    match database.format {
        LedgerFormat::Legacy => read_legacy_stored_page(
            database.db,
            view_id,
            after_ordinal,
            through_ordinal,
            &mut page,
        )?,
        LedgerFormat::V4 => {
            if let Some(view) = database.view_rows(view_id.as_str())? {
                let exhausted = view.ascending_page_rows(
                    after_ordinal,
                    through_ordinal,
                    &mut |row| -> LedgerResult<_> {
                        Ok(page
                            .push(row)
                            .map_continue(|()| Some(BULK_READ_BYTES - page.bytes)))
                    },
                )?;
                page.full = !exhausted;
            }
        }
    }
    Ok(page.finish())
}

fn read_legacy_stored_page(
    db: &Connection,
    view_id: &TranscriptViewId,
    after_ordinal: u64,
    through_ordinal: u64,
    page: &mut BoundedPageBuilder,
) -> LedgerResult<()> {
    let mut statement = db
        .prepare(
            "
    SELECT view_id, ordinal, kind, at, client_message_id, payload_json
    FROM transcript_rows
    WHERE view_id = ? AND ordinal > ? AND ordinal <= ?
    ORDER BY ordinal
  ",
        )
        .map_err(as_error)?;
    let selected = statement
        .query_map(
            params![
                view_id.as_str(),
                bind_ordinal(after_ordinal),
                bind_ordinal(through_ordinal)
            ],
            read_stored_row,
        )
        .map_err(as_error)?;
    for row in selected {
        if page.push(row.map_err(as_error)?).is_break() {
            break;
        }
    }
    Ok(())
}

#[derive(Default)]
struct BoundedPageBuilder {
    rows: Vec<StoredLedgerRow>,
    bytes: usize,
    full: bool,
}

impl BoundedPageBuilder {
    fn push(&mut self, row: StoredLedgerRow) -> ControlFlow<()> {
        let size = row.payload_json.len();
        if !self.rows.is_empty() && self.bytes + size > BULK_READ_BYTES {
            self.full = true;
            return ControlFlow::Break(());
        }
        self.bytes += size;
        self.rows.push(row);
        if self.rows.len() >= BULK_READ_ROWS || self.bytes >= BULK_READ_BYTES {
            self.full = true;
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    }

    fn finish(self) -> BoundedPage<StoredLedgerRow> {
        BoundedPage {
            rows: self.rows,
            exhausted: !self.full,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        codec::decode_ledger_row, contracts::LedgerRowData, input_submission::input_detail,
    };
    use garcon_contract::{
        agent_execution::{AgentAttachment, AgentAttachmentKind},
        chat_message_coercion::ChatImage,
        chat_types::UserMessage,
    };
    use garcon_js::{Number, json};

    #[test]
    fn staged_attachment_preserves_stored_bytes_and_semantic_validation() {
        let at = "2026-01-01T00:00:00.000Z";
        let mut data = "data:image/png;base64,".to_owned();
        data.push_str(&"YWJj".repeat(1024 * 1024));
        let name = "\\ud800\".png".to_owned();
        let mime_type = "image/png".to_owned();
        let detail = input_detail(
            UserMessage {
                timestamp: at.into(),
                content: "synthetic".into(),
                images: Some(vec![ChatImage {
                    data: data.clone(),
                    name: name.clone(),
                    mime_type: None,
                }]),
                metadata: None,
                presentation: None,
            },
            vec![AgentAttachment {
                kind: AgentAttachmentKind::Image,
                data,
                name: Some(name),
                mime_type,
            }],
            Some("client".into()),
            false,
        );
        let view = TranscriptViewId("view".into());
        for (detail, at) in [
            (detail.clone(), at),
            (detail.clone(), ""),
            (
                {
                    let mut detail = detail;
                    detail.attachments[0].data.clear();
                    detail
                },
                at,
            ),
        ] {
            let expected_payload = json::stable_stringify(&serde_json::json!({
                "providerMeta": null,
                "value": json::to_value(&detail).unwrap(),
            }));
            let drafts = [LedgerRowDraft {
                at: at.into(),
                provider_meta: None,
                data: LedgerRowData::UserInput { detail },
            }];
            let encoded = encode_drafts(&drafts).unwrap();
            assert!(encoded[0].user_input.is_some());
            assert_eq!(encoded[0].encoded.payload_json, expected_payload);
            let persisted = decode_ledger_row(&StoredLedgerRow {
                view_id: view.as_str().into(),
                ordinal: Number(1.0),
                kind: "user-input".into(),
                at: at.into(),
                client_message_id: Some("client".into()),
                payload_json: expected_payload,
            });
            match persisted {
                Ok(expected) => {
                    assert_eq!(materialize_rows(&view, &encoded, 1).unwrap(), [expected])
                }
                Err(expected) => assert_eq!(
                    materialize_rows(&view, &encoded, 1)
                        .unwrap_err()
                        .to_string(),
                    expected.to_string()
                ),
            }
        }
    }
}
