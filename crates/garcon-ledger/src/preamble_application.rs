use garcon_contract::{
    preamble_prefix::create_preamble_prefix,
    preambles::{PendingPreambleBoundary, Preamble, render_preamble_content},
    template_tokens::runtime_template_values,
};
use garcon_js::{InvalidTimeValue, parse_iso_timestamp};
use rusqlite::{OptionalExtension, params};

use crate::{
    codec::decode_stored_ledger_row,
    connection_entry::LedgerDatabase,
    contracts::{
        LedgerNoticeDetail, LedgerRowData, LedgerRowDraft, LedgerUserInputDetail, TranscriptViewId,
    },
    directories::LedgerFormat,
    errors::LedgerCodecError,
    ledger_v4::{corrupt_storage, lookup_row, preamble_boundary_key, preamble_boundary_ordinal},
    sqlite_operations::{LedgerResult, as_error, bind_ordinal},
};

#[derive(Debug)]
pub(crate) struct PreparedPreambleInput {
    pub detail: LedgerUserInputDetail,
    pub drafts: Vec<LedgerRowDraft>,
    pub provider_prefix: String,
}

pub(crate) fn has_preamble_boundary_proof(
    database: LedgerDatabase<'_>,
    view_id: &TranscriptViewId,
    boundary: &PendingPreambleBoundary,
) -> LedgerResult<bool> {
    let db = database.db;
    let key = preamble_boundary_key(boundary);
    if database.format == LedgerFormat::V4 {
        let Some(row) = lookup_row(database, view_id.as_str(), |seq| {
            preamble_boundary_ordinal(db, seq, key)
        })?
        else {
            return Ok(false);
        };
        return match decode_stored_ledger_row(&row)?.data {
            LedgerRowData::UserInput { detail }
                if detail.preamble_boundary.as_ref() == Some(boundary) =>
            {
                Ok(true)
            }
            _ => Err(corrupt_storage(
                "Transcript preamble proof does not match its input",
            )),
        };
    }
    if let Some(selection_revision) = key.selection_revision {
        let found = db
            .prepare_cached(
                "
      SELECT 1 AS found
      FROM transcript_rows
      WHERE view_id = ? AND kind = 'user-input'
        AND json_extract(payload_json, '$.value.preambleBoundary.kind') = ?
        AND json_extract(payload_json, '$.value.preambleBoundary.ownershipEpoch') = ?
        AND json_extract(payload_json, '$.value.preambleBoundary.selectionRevision') = ?
      LIMIT 1
    ",
            )
            .map_err(as_error)?
            .query_row(
                params![
                    view_id.as_str(),
                    key.kind,
                    key.ownership_epoch,
                    bind_ordinal(selection_revision)
                ],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map_err(as_error)?;
        return Ok(found.is_some());
    }
    let found = db
        .prepare_cached(
            "
    SELECT 1 AS found
    FROM transcript_rows
    WHERE view_id = ? AND kind = 'user-input'
      AND json_extract(payload_json, '$.value.preambleBoundary.kind') = ?
      AND json_extract(payload_json, '$.value.preambleBoundary.ownershipEpoch') = ?
    LIMIT 1
  ",
        )
        .map_err(as_error)?
        .query_row(
            params![view_id.as_str(), key.kind, key.ownership_epoch],
            |row| row.get::<_, i64>(0),
        )
        .optional()
        .map_err(as_error)?;
    Ok(found.is_some())
}

pub(crate) fn prepare_preamble_input(
    chat_id: &str,
    at: &str,
    detail: &LedgerUserInputDetail,
    boundary: Option<&PendingPreambleBoundary>,
    preambles: &[Preamble],
) -> LedgerResult<PreparedPreambleInput> {
    if boundary.is_some()
        && detail
            .client_message_id
            .as_ref()
            .is_none_or(String::is_empty)
    {
        return Err(
            LedgerCodecError::Type("Boundary input requires a client message ID".into()).into(),
        );
    }
    let values =
        runtime_template_values(chat_id, parse_iso_timestamp(at).ok_or(InvalidTimeValue)?)?;
    let application = if boundary.is_some() {
        let contents = preambles
            .iter()
            .map(|preamble| render_preamble_content(&preamble.definition.content, &values))
            .collect::<Result<Vec<_>, _>>()?;
        create_preamble_prefix(&contents.iter().map(String::as_str).collect::<Vec<_>>())?
    } else {
        None
    };
    let mut detail = detail.clone();
    detail.preamble_boundary = boundary.cloned();
    detail.preamble_prefix_receipt = application.as_ref().map(|value| value.receipt.clone());
    if detail
        .client_message_id
        .as_ref()
        .is_some_and(String::is_empty)
    {
        return Err(LedgerCodecError::Type("Client message ID must be non-empty".into()).into());
    }

    let mut drafts = Vec::new();
    if application.is_some() {
        let refs: Vec<_> = preambles
            .iter()
            .map(|preamble| {
                serde_json::json!({
                    "id": preamble.id, "title": preamble.definition.title,
                })
            })
            .collect();
        drafts.push(LedgerRowDraft {
            at: at.into(),
            provider_meta: None,
            data: LedgerRowData::Notice {
                message: "Preambles applied".into(),
                detail: LedgerNoticeDetail::Other(
                    serde_json::json!({
                        "type": "preamble-application", "preambles": refs,
                    })
                    .into(),
                ),
            },
        });
    }
    drafts.push(LedgerRowDraft {
        at: at.into(),
        provider_meta: None,
        data: LedgerRowData::UserInput {
            detail: detail.clone(),
        },
    });
    Ok(PreparedPreambleInput {
        detail,
        drafts,
        provider_prefix: application.map_or_else(String::new, |value| value.prefix),
    })
}
