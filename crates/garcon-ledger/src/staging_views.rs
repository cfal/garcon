use std::collections::HashSet;

use garcon_js::utf16;
use rusqlite::{Connection, params};
use serde_json::Value;

use crate::{
    codec::{
        EncodedLedgerDraft, StoredLedgerRow, decode_stored_ledger_row, encode_draft_for_staging,
        materialize_staged_row,
    },
    contracts::{LedgerRow, LedgerRowDraft, TranscriptViewId},
    errors::LedgerError,
    sqlite_operations::{LedgerResult, as_error, bind_ordinal, read_stored_row},
};

mod managed_batch;
mod state;
pub(crate) use managed_batch::{Batch, delete_staging_batch};
pub(crate) use state::{StagingViews, warn_staging_cleanup_deferred};

const BULK_READ_ROWS: usize = 1000;
const BULK_READ_BYTES: usize = 4 * 1024 * 1024;

pub struct EncodedDraft<'a> {
    pub draft: &'a LedgerRowDraft,
    pub encoded: EncodedLedgerDraft,
    user_input: Option<Value>,
}

pub(crate) fn encoded_payload_bytes(rows: &[EncodedDraft<'_>]) -> usize {
    rows.iter().map(|row| row.encoded.payload_json.len()).sum()
}

pub fn encode_drafts(drafts: &[LedgerRowDraft]) -> LedgerResult<Vec<EncodedDraft<'_>>> {
    let mut client_message_ids = HashSet::new();
    drafts
        .iter()
        .map(|draft| encode_draft(draft, &mut client_message_ids))
        .collect()
}

fn encode_draft<'a>(
    draft: &'a LedgerRowDraft,
    client_message_ids: &mut HashSet<String>,
) -> LedgerResult<EncodedDraft<'a>> {
    let (encoded, user_input) = encode_draft_for_staging(draft)?;
    if let Some(id) = &encoded.client_message_id
        && !id.is_empty()
        && !client_message_ids.insert(id.clone())
    {
        return Err(LedgerError::Schema(
            "Transcript view contains duplicate client message IDs".into(),
        )
        .into());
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
) -> LedgerResult<Vec<LedgerRow>> {
    rows.iter()
        .enumerate()
        .map(|(index, row)| {
            materialize_staged_row(
                view_id,
                first_ordinal + index as u64,
                row.draft,
                &row.encoded,
                row.user_input.as_ref(),
            )
            .map_err(as_error)
        })
        .collect()
}

pub fn insert_encoded_rows(
    db: &Connection,
    view_id: &TranscriptViewId,
    rows: &[EncodedDraft<'_>],
    first_ordinal: u64,
) -> LedgerResult<()> {
    insert_rows(
        db,
        view_id,
        rows.iter()
            .map(|row| (row.draft.data.kind(), row.draft.at.as_str(), &row.encoded)),
        first_ordinal,
    )
}

fn insert_rows<'a>(
    db: &Connection,
    view_id: &TranscriptViewId,
    rows: impl ExactSizeIterator<Item = (&'static str, &'a str, &'a EncodedLedgerDraft)>,
    first_ordinal: u64,
) -> LedgerResult<()> {
    #[cfg(feature = "test-support")]
    let mut timing = None;
    #[cfg(feature = "test-support")]
    let has_second_row = rows.len() > 1;
    let mut statement = db
        .prepare_cached(
            "
    INSERT INTO transcript_rows(
      view_id, ordinal, kind, at, client_message_id, payload_json
    ) VALUES (?, ?, ?, ?, ?, ?)
  ",
        )
        .map_err(as_error)?;
    for (index, (kind, at, encoded)) in rows.enumerate() {
        statement
            .execute(params![
                view_id.as_str(),
                bind_ordinal(first_ordinal + index as u64),
                kind,
                at,
                encoded.client_message_id,
                encoded.payload_json,
            ])
            .map_err(as_error)?;
        #[cfg(feature = "test-support")]
        if index == 0 && has_second_row {
            timing = Some(crate::storage_gate::enter_db_io(
                crate::storage_gate::IoKind::BulkStage,
                db,
            ));
        }
    }
    #[cfg(feature = "test-support")]
    if let Some(timing) = timing {
        timing.finish(true);
    }
    Ok(())
}

pub(crate) fn promote_staging_view(
    db: &Connection,
    view_id: &TranscriptViewId,
) -> LedgerResult<()> {
    let changes = db.prepare_cached("UPDATE transcript_views SET status = 'current' WHERE status = 'staging' AND view_id = ?")
        .and_then(|mut statement| statement.execute([view_id.as_str()])).map_err(as_error)?;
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
    db: &Connection,
    view_id: &TranscriptViewId,
    after_ordinal: u64,
    through_ordinal: u64,
) -> LedgerResult<BoundedPage<LedgerRow>> {
    let page = read_bounded_stored_page(db, view_id, after_ordinal, through_ordinal)?;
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
    db: &Connection,
    view_id: &TranscriptViewId,
    after_ordinal: u64,
    through_ordinal: u64,
) -> LedgerResult<BoundedPage<StoredLedgerRow>> {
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
    let mut rows = Vec::new();
    let mut units = 0;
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
        let row = row.map_err(as_error)?;
        units += utf16::len(&row.payload_json);
        rows.push(row);
        if rows.len() >= BULK_READ_ROWS || units >= BULK_READ_BYTES {
            return Ok(BoundedPage {
                rows,
                exhausted: false,
            });
        }
    }
    Ok(BoundedPage {
        rows,
        exhausted: true,
    })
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
