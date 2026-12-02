use std::collections::HashSet;

use garcon_js::{json::Opaque, utf16};
use rusqlite::{Connection, params};

use crate::{
    codec::{
        EncodedLedgerDraft, StoredLedgerRow, decode_stored_ledger_row, encode_draft_for_staging,
        materialize_staged_row, validate_staged_row,
    },
    contracts::{LedgerRow, LedgerRowDraft, TranscriptViewId},
    errors::LedgerError,
    sqlite_operations::{LedgerResult, as_error, bind_ordinal, read_stored_row},
};

mod state;
pub(crate) use state::StagingViews;

const BULK_READ_ROWS: usize = 1000;
const BULK_READ_BYTES: usize = 4 * 1024 * 1024;

pub struct EncodedDraft<'a> {
    pub draft: &'a LedgerRowDraft,
    pub encoded: EncodedLedgerDraft,
    payload: Opaque,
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
    let (encoded, payload) = encode_draft_for_staging(draft)?;
    let row = EncodedDraft {
        draft,
        encoded,
        payload,
    };
    if let Some(id) = &row.encoded.client_message_id
        && !id.is_empty()
        && !client_message_ids.insert(id.clone())
    {
        return Err(LedgerError::Schema(
            "Transcript view contains duplicate client message IDs".into(),
        )
        .into());
    }
    Ok(row)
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
                &row.payload,
            )
            .map_err(as_error)
        })
        .collect()
}

/// Checks that every row decodes as [`materialize_rows`] would, without
/// building rows that a bulk write discards.
pub fn validate_rows(
    view_id: &TranscriptViewId,
    rows: &[EncodedDraft<'_>],
    first_ordinal: u64,
) -> LedgerResult<()> {
    for (index, row) in rows.iter().enumerate() {
        validate_staged_row(
            view_id,
            first_ordinal + index as u64,
            row.draft,
            &row.encoded,
            &row.payload,
        )
        .map_err(as_error)?;
    }
    Ok(())
}

pub fn insert_encoded_rows(
    db: &Connection,
    view_id: &TranscriptViewId,
    rows: &[EncodedDraft<'_>],
    first_ordinal: u64,
) -> LedgerResult<()> {
    let mut statement = db
        .prepare_cached(
            "
    INSERT INTO transcript_rows(
      view_id, ordinal, kind, at, client_message_id, payload_json
    ) VALUES (?, ?, ?, ?, ?, ?)
  ",
        )
        .map_err(as_error)?;
    for (index, row) in rows.iter().enumerate() {
        statement
            .execute(params![
                view_id.as_str(),
                bind_ordinal(first_ordinal + index as u64),
                row.draft.data.kind(),
                row.draft.at,
                row.encoded.client_message_id,
                row.encoded.payload_json,
            ])
            .map_err(as_error)?;
    }
    Ok(())
}

pub fn promote_staging_view(db: &Connection, view_id: &TranscriptViewId) -> LedgerResult<()> {
    let changes = db.prepare_cached("UPDATE transcript_views SET status = 'current' WHERE status = 'staging' AND view_id = ?")
        .and_then(|mut statement| statement.execute([view_id.as_str()])).map_err(as_error)?;
    if changes != 1 {
        return Err(LedgerError::Schema("Transcript staging promotion failed".into()).into());
    }
    Ok(())
}

#[derive(Debug)]
pub struct BoundedPage<Row> {
    pub rows: Vec<Row>,
    pub exhausted: bool,
}

pub fn read_bounded_page(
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

pub fn read_bounded_stored_page(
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

    #[test]
    fn validating_the_payload_tree_accepts_and_refuses_as_decoding_the_stored_text() {
        use crate::contracts::{
            LedgerAgentSwitchDetail, LedgerNoticeDetail, RunOrigin, RunOutcome,
        };
        use garcon_contract::chat_types::parse_chat_message;
        use garcon_interface::producer::AgentEstablishedSession;
        use serde_json::json;

        let at = "2026-01-01T00:00:00.000Z";
        let message = |value| parse_chat_message(&value).unwrap().unwrap();
        let provider = |at: &str, meta: Option<serde_json::Value>, value| LedgerRowDraft {
            at: at.into(),
            provider_meta: meta.map(Into::into),
            data: LedgerRowData::ProviderRow {
                message: message(value),
            },
        };
        let notice = |text: &str, detail: serde_json::Value| LedgerRowDraft {
            at: at.into(),
            provider_meta: None,
            data: LedgerRowData::Notice {
                message: text.into(),
                detail: LedgerNoticeDetail::Other(detail.into()),
            },
        };
        let switch = |executor: &str| LedgerRowDraft {
            at: at.into(),
            provider_meta: None,
            data: LedgerRowData::AgentSwitch {
                detail: LedgerAgentSwitchDetail {
                    from_executor_id: Some(executor.into()),
                    to_executor_id: None,
                    from_agent_id: "synthetic-a".into(),
                    to_agent_id: "synthetic-b".into(),
                    from_model: None,
                    to_model: Some("synthetic-model".into()),
                },
            },
        };
        let user = json!({"type": "user-message", "timestamp": at, "content": "Synthetic \u{1F600} request."});
        let tool = json!({
            "type": "bash-tool-use", "timestamp": at, "toolId": "tool-1", "command": "true",
        });
        let drafts = [
            provider(at, None, user.clone()),
            provider("", None, user.clone()),
            provider(
                at,
                Some(json!({"2": 1.5, "1": [1e21, -0.0], "turn": "t"})),
                tool.clone(),
            ),
            provider(at, Some(json!(["not", "an", "object"])), user.clone()),
            provider(at, Some(json!("text")), tool),
            notice(
                "Synthetic notice",
                json!({"type": "synthetic", "10": true, "9": null}),
            ),
            notice("", json!({"type": "synthetic"})),
            notice("Synthetic notice", json!("not an object")),
            switch("local"),
            switch("not a valid executor id \u{0}"),
            LedgerRowDraft {
                at: at.into(),
                provider_meta: None,
                data: LedgerRowData::Session {
                    detail: AgentEstablishedSession {
                        agent_session_id: "synthetic-session".into(),
                        native_session: None,
                        native_seed_receipt: None,
                    },
                },
            },
            LedgerRowDraft {
                at: at.into(),
                provider_meta: None,
                data: LedgerRowData::Session {
                    detail: AgentEstablishedSession {
                        agent_session_id: String::new(),
                        native_session: None,
                        native_seed_receipt: None,
                    },
                },
            },
            LedgerRowDraft {
                at: at.into(),
                provider_meta: None,
                data: LedgerRowData::RunEnded {
                    outcome: RunOutcome::Failed,
                    origin: RunOrigin::Provider,
                    error: None,
                },
            },
        ];
        let view = TranscriptViewId("view".into());
        let mut refused = 0;
        for draft in &drafts {
            let encoded = encode_drafts(std::slice::from_ref(draft)).unwrap();
            let decoded = materialize_rows(&view, &encoded, 7)
                .map(drop)
                .map_err(|error| error.to_string());
            let validated = validate_rows(&view, &encoded, 7).map_err(|error| error.to_string());
            assert_eq!(validated, decoded, "{draft:?}");
            refused += usize::from(decoded.is_err());
        }
        assert!(refused >= 5, "the cases include refusals: {refused}");
    }

    /// Guards the bulk staging cost: validation must not parse each stored row
    /// again. Timing-based, so it runs on request:
    /// `cargo test --release -p garcon-ledger --lib staging_validation_is_cheaper -- --ignored`.
    #[test]
    #[ignore = "timing benchmark"]
    fn staging_validation_is_cheaper_than_decoding_the_stored_text() {
        use garcon_contract::chat_types::parse_chat_message;
        use std::time::{Duration, Instant};

        let body = "Synthetic staged history. ".repeat(8);
        let drafts: Vec<_> = (0..5_000)
            .map(|index| LedgerRowDraft {
                at: "2026-01-01T00:00:00.000Z".into(),
                provider_meta: None,
                data: LedgerRowData::ProviderRow {
                    message: parse_chat_message(&serde_json::json!({
                        "type": "assistant-message",
                        "timestamp": "2026-01-01T00:00:00.000Z",
                        "content": format!("Reply {index}. {body}"),
                    }))
                    .unwrap()
                    .unwrap(),
                },
            })
            .collect();
        let encoded = encode_drafts(&drafts).unwrap();
        let view = TranscriptViewId("view".into());
        let fastest = |run: &dyn Fn()| {
            (0..5)
                .map(|_| {
                    let started = Instant::now();
                    run();
                    started.elapsed()
                })
                .min()
                .unwrap_or(Duration::MAX)
        };
        let decoding = fastest(&|| drop(materialize_rows(&view, &encoded, 1).unwrap()));
        let validating = fastest(&|| validate_rows(&view, &encoded, 1).unwrap());
        assert!(
            validating * 3 < decoding * 2,
            "validation {validating:?} is not clearly cheaper than decoding {decoding:?}"
        );
    }
}
