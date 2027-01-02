use std::collections::HashMap;

use garcon_contract::{
    chat_types::ChatMessage,
    script_result::{ScriptOutcomeStored, ScriptRequestStored, ScriptUpdateStored},
    transcript_notice_details::{
        is_carryover_migration_quarantine_notice_detail,
        is_inter_agent_message_received_notice_detail, is_preamble_application_notice_detail,
        is_publication_gap_notice_detail,
    },
};
use garcon_js::json::Opaque;

use rusqlite::{Connection, params, types::ValueRef};
use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    codec::decode_stored_ledger_row,
    connection_entry::LedgerDatabase,
    contracts::{
        LedgerNoticeDetail, LedgerRow, LedgerRowData, LedgerRowDraft, TranscriptViewId,
        is_conversational_ledger_row, is_presentation_only_provider_row,
    },
    directories::LedgerFormat,
    ledger_v4::EdgeRow,
    presentation::{
        SCRIPT_UPDATE_SUMMARY, WatchUpdateFacts, historical_watch_evidence,
        is_watch_control_notice, safe_watch_update_detail, safe_watch_update_facts,
    },
    sqlite_operations::{
        LedgerResult, as_error, bind_ordinal, non_negative_integer, read_stored_row,
    },
    store::{TranscriptLedgerStore, assert_current},
};

const PREVIEW_EDGE_ROWS: u64 = 32;
const PREVIEW_ROW_BYTES: u64 = 64 * 1024;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewEdges {
    pub head: Vec<LedgerRow>,
    pub first_omitted_head_ordinal: Option<u64>,
    pub tail: Vec<LedgerRow>,
}

#[derive(Debug, Serialize)]
pub struct PreviewMessages {
    pub first: ChatMessage,
    pub last: ChatMessage,
}

impl TranscriptLedgerStore {
    pub fn preview_edges(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
    ) -> LedgerResult<PreviewEdges> {
        self.read(chat_id, |entry| {
            assert_current(entry, view_id)?;
            read_preview_edges(entry.database(), view_id, entry.next_ordinal - 1)
        })
    }
}

fn received_chat_message(detail: &Value) -> bool {
    detail.get("fromRunId").is_none() && is_inter_agent_message_received_notice_detail(detail)
}

pub(crate) fn message_for_carryover_row(chat_id: &str, row: &LedgerRow) -> Option<ChatMessage> {
    match &row.data {
        LedgerRowData::Notice {
            detail: LedgerNoticeDetail::Other(detail),
            ..
        } if received_chat_message(detail.as_value()) => {
            crate::presentation::ledger_row_to_message(chat_id, row)
        }
        _ => message_for_conversation_row(row),
    }
}

pub fn message_for_conversation_row(row: &LedgerRow) -> Option<ChatMessage> {
    match &row.data {
        LedgerRowData::UserInput { detail } => Some(ChatMessage::User(detail.message.clone())),
        LedgerRowData::ProviderRow { message } if is_conversational_ledger_row(row) => {
            Some(message.clone())
        }
        _ => None,
    }
}

pub fn preview_messages(edges: &PreviewEdges) -> Option<PreviewMessages> {
    let first_user = edges.head.iter().find(|row| {
        matches!(
            &row.data,
            LedgerRowData::UserInput { .. }
                | LedgerRowData::ProviderRow {
                    message: ChatMessage::User(_)
                }
        )
    });
    if edges
        .first_omitted_head_ordinal
        .is_some_and(|omitted| first_user.is_none_or(|row| row.ordinal > omitted))
    {
        return None;
    }
    let head = first_user.or_else(|| {
        edges
            .head
            .iter()
            .find(|row| is_conversational_ledger_row(row))
    })?;
    let tail = edges
        .tail
        .iter()
        .rfind(|row| is_conversational_ledger_row(row))?;
    Some(PreviewMessages {
        first: message_for_conversation_row(head)?,
        last: message_for_conversation_row(tail)?,
    })
}

#[derive(Default)]
pub(crate) struct ScriptCorrelationRemapper {
    segment: u64,
    requests: HashMap<(String, u64), ScriptRequestAddress>,
}

struct ScriptRequestAddress {
    segment: u64,
    invocation_id: Option<String>,
    destination_ordinal: u64,
}

impl ScriptCorrelationRemapper {
    pub(crate) fn start_segment(&mut self) {
        self.segment += 1;
    }

    pub(crate) fn record_request(
        &mut self,
        source_view_id: &str,
        source_ordinal: u64,
        detail: &Value,
        destination_ordinal: u64,
    ) {
        let invocation_id = match ScriptRequestStored::parse_detail_value(detail) {
            Some(ScriptRequestStored::Current { invocation_id, .. }) => Some(invocation_id),
            Some(ScriptRequestStored::Legacy) => None,
            None => return,
        };
        self.requests.insert(
            (source_view_id.to_owned(), source_ordinal),
            ScriptRequestAddress {
                segment: self.segment,
                invocation_id,
                destination_ordinal,
            },
        );
    }

    pub(crate) fn remap_outcome_or_update(
        &self,
        source_view_id: &str,
        detail: &Value,
        target_view_id: &TranscriptViewId,
    ) -> Option<Value> {
        let (request_view_id, request_ordinal, invocation_id, native_result_input) =
            parse_script_correlation(detail)?;
        if native_result_input || request_view_id.as_str() != source_view_id {
            return None;
        }
        let address = self.requests.get(&(request_view_id, request_ordinal))?;
        if address.segment != self.segment {
            return None;
        }
        let matched = match (&address.invocation_id, invocation_id.as_deref()) {
            (Some(expected), Some(actual)) => expected == actual,
            (None, None) => true,
            _ => false,
        };
        if !matched {
            return None;
        }
        let mut wire = detail.clone();
        wire["requestViewId"] = json!(target_view_id.as_str());
        wire["requestOrdinal"] = json!(address.destination_ordinal);
        Some(wire)
    }

    pub(crate) fn remap_script_notice(
        &mut self,
        source_view_id: &str,
        source_ordinal: u64,
        detail: &mut Opaque,
        message: &mut String,
        target_view_id: &TranscriptViewId,
        destination_ordinal: u64,
    ) -> bool {
        let value = detail.as_value();
        match value.get("type").and_then(Value::as_str) {
            Some("script-request") => {
                self.record_request(source_view_id, source_ordinal, value, destination_ordinal);
                true
            }
            Some("script-outcome") => {
                if let Some(watch) = historical_watch_evidence(value, message.as_str()) {
                    let remapped =
                        self.remap_outcome_or_update(source_view_id, value, target_view_id);
                    let (request_view_id, request_ordinal) =
                        script_request_address(remapped.as_ref())
                            .or_else(|| script_request_address(Some(value)))
                            .unwrap_or_else(|| {
                                (watch.request_view_id.clone(), watch.request_ordinal)
                            });
                    let facts = WatchUpdateFacts {
                        status: watch.status,
                        count: watch.count,
                        code: watch.code,
                    };
                    *detail = safe_watch_update_detail(
                        &request_view_id,
                        request_ordinal,
                        target_view_id.as_str(),
                        destination_ordinal,
                        &facts,
                    )
                    .into();
                    *message = SCRIPT_UPDATE_SUMMARY.to_owned();
                } else {
                    if is_watch_control_notice(value, message.as_str()) {
                        *message = SCRIPT_UPDATE_SUMMARY.to_owned();
                    }
                    if let Some(wire) =
                        self.remap_outcome_or_update(source_view_id, value, target_view_id)
                    {
                        *detail = wire.into();
                    }
                }
                true
            }
            Some("script-update") => {
                let stored = ScriptUpdateStored::parse_detail_value(value);
                let facts = stored.as_ref().and_then(|stored| {
                    safe_watch_update_facts(stored, source_view_id, source_ordinal)
                });
                if let (Some(stored), Some(facts)) = (stored, facts) {
                    let remapped =
                        self.remap_outcome_or_update(source_view_id, value, target_view_id);
                    let (request_view_id, request_ordinal) =
                        script_request_address(remapped.as_ref())
                            .or_else(|| script_request_address(Some(value)))
                            .unwrap_or_else(|| {
                                (stored.request_view_id.clone(), stored.request_ordinal)
                            });
                    *detail = safe_watch_update_detail(
                        &request_view_id,
                        request_ordinal,
                        target_view_id.as_str(),
                        destination_ordinal,
                        &facts,
                    )
                    .into();
                    *message = SCRIPT_UPDATE_SUMMARY.to_owned();
                } else {
                    if is_watch_control_notice(value, message.as_str()) {
                        *message = SCRIPT_UPDATE_SUMMARY.to_owned();
                    }
                    if let Some(wire) =
                        self.remap_outcome_or_update(source_view_id, value, target_view_id)
                    {
                        *detail = wire.into();
                    }
                }
                true
            }
            _ => false,
        }
    }
}

fn script_request_address(value: Option<&Value>) -> Option<(String, u64)> {
    let value = value?;
    parse_script_correlation(value)
        .map(|(request_view_id, request_ordinal, _, _)| (request_view_id, request_ordinal))
}

fn parse_script_correlation(detail: &Value) -> Option<(String, u64, Option<String>, bool)> {
    match detail.get("type").and_then(Value::as_str)? {
        "script-outcome" => {
            let stored = ScriptOutcomeStored::parse_detail_value(detail)?;
            Some((
                stored.request_view_id,
                stored.request_ordinal,
                stored.invocation_id,
                stored.native_result_input,
            ))
        }
        "script-update" => {
            let stored = ScriptUpdateStored::parse_detail_value(detail)?;
            Some((
                stored.request_view_id,
                stored.request_ordinal,
                stored.invocation_id,
                stored.native_result_input,
            ))
        }
        _ => None,
    }
}

pub struct FrozenConversationDrafts {
    target_view_id: TranscriptViewId,
    correlations: ScriptCorrelationRemapper,
    drafts: Vec<LedgerRowDraft>,
}

impl FrozenConversationDrafts {
    pub fn new(target_view_id: TranscriptViewId) -> Self {
        Self {
            target_view_id,
            correlations: ScriptCorrelationRemapper::default(),
            drafts: Vec::new(),
        }
    }

    pub fn push(&mut self, row: &LedgerRow) {
        self.push_with_provider_meta(row, false);
    }

    pub fn push_native(&mut self, row: &LedgerRow) {
        self.push_with_provider_meta(row, true);
    }

    pub fn next_ordinal(&self) -> u64 {
        self.drafts.len() as u64 + 1
    }

    fn push_with_provider_meta(&mut self, row: &LedgerRow, preserve_provider_meta: bool) {
        let mut data = match &row.data {
            LedgerRowData::UserInput { .. } | LedgerRowData::AgentSwitch { .. } => row.data.clone(),
            LedgerRowData::ProviderRow { message } if !is_presentation_only_provider_row(row) => {
                let mut message = message.clone();
                if let ChatMessage::Assistant(message) = &mut message {
                    message.questions = None;
                }
                LedgerRowData::ProviderRow { message }
            }
            LedgerRowData::Notice {
                detail: LedgerNoticeDetail::Other(detail),
                ..
            } if is_carryover_migration_quarantine_notice_detail(detail.as_value())
                || is_preamble_application_notice_detail(detail.as_value())
                || is_publication_gap_notice_detail(detail.as_value())
                || received_chat_message(detail.as_value())
                || matches!(
                    detail.as_value()["type"].as_str(),
                    Some("script-request" | "script-outcome" | "script-update")
                ) =>
            {
                row.data.clone()
            }
            _ => return,
        };
        let destination_ordinal = self.next_ordinal();
        match &mut data {
            LedgerRowData::AgentSwitch { .. } => self.correlations.start_segment(),
            LedgerRowData::Notice {
                message,
                detail: LedgerNoticeDetail::Other(detail),
            } => {
                self.correlations.remap_script_notice(
                    row.view_id.as_str(),
                    row.ordinal,
                    detail,
                    message,
                    &self.target_view_id,
                    destination_ordinal,
                );
            }
            _ => {}
        }
        self.drafts.push(LedgerRowDraft {
            at: row.at.clone(),
            provider_meta: if preserve_provider_meta {
                row.provider_meta.clone()
            } else {
                None
            },
            data,
        });
    }

    pub fn into_drafts(self) -> Vec<LedgerRowDraft> {
        self.drafts
    }
}

pub fn frozen_conversation_drafts(
    rows: &[LedgerRow],
    target_view_id: &TranscriptViewId,
) -> Vec<LedgerRowDraft> {
    let mut copy = FrozenConversationDrafts::new(target_view_id.clone());
    for row in rows {
        copy.push(row);
    }
    copy.into_drafts()
}

pub(crate) fn read_preview_edges(
    database: LedgerDatabase<'_>,
    view_id: &TranscriptViewId,
    last: u64,
) -> LedgerResult<PreviewEdges> {
    match database.format {
        LedgerFormat::Legacy => read_legacy_preview_edges(database.db, view_id, last),
        LedgerFormat::V4 => read_v4_preview_edges(database, view_id, last),
    }
}

fn read_v4_preview_edges(
    database: LedgerDatabase<'_>,
    view_id: &TranscriptViewId,
    last: u64,
) -> LedgerResult<PreviewEdges> {
    let mut edges = PreviewEdges {
        head: Vec::new(),
        first_omitted_head_ordinal: None,
        tail: Vec::new(),
    };
    let Some(view) = database.view_rows(view_id.as_str())? else {
        return Ok(edges);
    };
    let head_end = PREVIEW_EDGE_ROWS;
    let tail_start = last.saturating_sub(PREVIEW_EDGE_ROWS - 1).max(1);
    let mut take = |row: EdgeRow| -> LedgerResult<()> {
        match row {
            EdgeRow::Stored(row) if is_preview_kind(&row.kind) => {
                let ordinal = row.ordinal.0 as u64;
                let decoded = decode_stored_ledger_row(&row)?;
                if (tail_start..=last).contains(&ordinal) {
                    edges.tail.push(decoded.clone());
                }
                if ordinal <= head_end {
                    edges.head.push(decoded);
                }
            }
            EdgeRow::Oversized { ordinal, kind } if is_preview_kind(&kind) => {
                if ordinal <= head_end && edges.first_omitted_head_ordinal.is_none() {
                    edges.first_omitted_head_ordinal = Some(ordinal);
                }
            }
            EdgeRow::Stored(_) | EdgeRow::Oversized { .. } => {}
        }
        Ok(())
    };
    if tail_start <= head_end + 1 {
        view.edge_rows(0, head_end.max(last), PREVIEW_ROW_BYTES, &mut take)?;
    } else {
        view.edge_rows(0, head_end, PREVIEW_ROW_BYTES, &mut take)?;
        view.edge_rows(tail_start - 1, last, PREVIEW_ROW_BYTES, &mut take)?;
    }
    Ok(edges)
}

fn is_preview_kind(kind: &str) -> bool {
    kind == "user-input" || kind == "provider-row"
}

fn read_legacy_preview_edges(
    db: &Connection,
    view_id: &TranscriptViewId,
    last: u64,
) -> LedgerResult<PreviewEdges> {
    let mut statement = db
        .prepare_cached(
            "SELECT view_id, ordinal, kind, at, client_message_id,
            CASE WHEN length(CAST(payload_json AS BLOB)) <= ? THEN payload_json END AS payload_json
        FROM transcript_rows
        WHERE view_id = ? AND ordinal BETWEEN ? AND ? AND kind IN ('user-input', 'provider-row')
        ORDER BY ordinal",
        )
        .map_err(as_error)?;
    let mut edge = |start, end| -> LedgerResult<(Vec<LedgerRow>, Option<u64>)> {
        let mut first_omission = None;
        let mut decoded = Vec::new();
        let mut rows = statement
            .query(params![
                PREVIEW_ROW_BYTES as i64,
                view_id.as_str(),
                bind_ordinal(start),
                bind_ordinal(end)
            ])
            .map_err(as_error)?;
        while let Some(row) = rows.next().map_err(as_error)? {
            if matches!(row.get_ref(5).map_err(as_error)?, ValueRef::Null) {
                if first_omission.is_none() {
                    first_omission = Some(
                        non_negative_integer(row.get(1).map_err(as_error)?, 1).map_err(as_error)?,
                    );
                }
            } else {
                decoded.push(decode_stored_ledger_row(
                    &read_stored_row(row).map_err(as_error)?,
                )?);
            }
        }
        Ok((decoded, first_omission))
    };
    let (head, first_omitted_head_ordinal) = edge(1, PREVIEW_EDGE_ROWS)?;
    let (tail, _) = edge(last.saturating_sub(PREVIEW_EDGE_ROWS - 1).max(1), last)?;
    Ok(PreviewEdges {
        head,
        first_omitted_head_ordinal,
        tail,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::contracts::{
        LedgerNoticeDetail, LedgerRowData, RunOrigin, RunOutcome, transcript_view_id,
    };
    use crate::tests::{
        agent_switch_detail, draft_detail, draft_message, script_request, script_result,
        watch_control, watch_result_detail,
    };

    #[test]
    fn frozen_drafts_preserve_script_invocation_ids_and_redacted_projection() {
        let view = transcript_view_id("41a9eae5-d032-4acd-97d9-411408afc8ae").unwrap();
        let invocation = "11111111-1111-4111-8111-111111111111";
        let rows = [
            script_request(Some(invocation)),
            json!({
                "type": "script-outcome",
                "invocationId": invocation,
                "requestViewId": view.as_str(),
                "requestOrdinal": 1,
                "status": "ok",
                "returnKind": "value",
                "effectCount": 0,
                "executorId": "remote-1",
            }),
            script_result(
                "script-update",
                Some(invocation),
                view.as_str(),
                json!(1),
                false,
            ),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, detail)| LedgerRow {
            view_id: view.clone(),
            ordinal: index as u64 + 1,
            at: "2026-11-28T09:00:00.000Z".into(),
            provider_meta: None,
            data: LedgerRowData::Notice {
                message: "Script".into(),
                detail: LedgerNoticeDetail::Other(detail.into()),
            },
        })
        .collect::<Vec<_>>();
        let drafts = frozen_conversation_drafts(&rows, &view);
        assert_eq!(drafts.len(), 3);
        for (draft, row) in drafts.iter().zip(&rows) {
            assert_eq!(draft.data, row.data);
        }
        let encoded = crate::codec::encode_ledger_draft(&drafts[0]).unwrap();
        assert!(encoded.payload_json.contains(invocation));
    }

    fn script_row(view: &TranscriptViewId, ordinal: u64, data: LedgerRowData) -> LedgerRow {
        LedgerRow {
            view_id: view.clone(),
            ordinal,
            at: "2026-11-28T09:00:00.000Z".into(),
            provider_meta: None,
            data,
        }
    }

    fn script_notice(view: &TranscriptViewId, ordinal: u64, detail: Value) -> LedgerRow {
        script_row(
            view,
            ordinal,
            LedgerRowData::Notice {
                message: "Script".into(),
                detail: LedgerNoticeDetail::Other(detail.into()),
            },
        )
    }

    fn watch_notice(
        view: &TranscriptViewId,
        ordinal: u64,
        request_ordinal: u64,
        message: String,
    ) -> LedgerRow {
        script_row(
            view,
            ordinal,
            LedgerRowData::Notice {
                message,
                detail: LedgerNoticeDetail::Other(
                    watch_result_detail(view.as_str(), request_ordinal).into(),
                ),
            },
        )
    }

    fn destination_rows(target: &TranscriptViewId, drafts: &[LedgerRowDraft]) -> Vec<LedgerRow> {
        drafts
            .iter()
            .enumerate()
            .map(|(index, draft)| LedgerRow {
                view_id: target.clone(),
                ordinal: index as u64 + 1,
                at: draft.at.clone(),
                provider_meta: None,
                data: draft.data.clone(),
            })
            .collect()
    }

    fn agent_switch_row(view: &TranscriptViewId, ordinal: u64) -> LedgerRow {
        script_row(
            view,
            ordinal,
            LedgerRowData::AgentSwitch {
                detail: agent_switch_detail(),
            },
        )
    }

    #[test]
    fn frozen_drafts_remap_only_proven_script_correlations() {
        let view = transcript_view_id("41a9eae5-d032-4acd-97d9-411408afc8ae").unwrap();
        let target = transcript_view_id("52b9eae5-d032-4acd-97d9-411408afc8ae").unwrap();
        let invocation = "11111111-1111-4111-8111-111111111111";
        let other = "22222222-2222-4222-8222-222222222222";
        let dropped = || LedgerRowData::RunEnded {
            outcome: RunOutcome::Finished,
            origin: RunOrigin::Provider,
            error: None,
        };
        let rows = vec![
            script_row(&view, 1, dropped()),
            script_notice(&view, 2, script_request(Some(invocation))),
            script_row(&view, 3, dropped()),
            script_notice(
                &view,
                4,
                script_result(
                    "script-outcome",
                    Some(invocation),
                    view.as_str(),
                    json!(2),
                    false,
                ),
            ),
            script_notice(
                &view,
                5,
                script_result(
                    "script-update",
                    Some(invocation),
                    view.as_str(),
                    json!(2),
                    false,
                ),
            ),
            script_notice(&view, 6, json!({"type": "script-request"})),
            script_row(&view, 7, dropped()),
            script_notice(
                &view,
                8,
                json!({
                    "type": "script-outcome",
                    "requestViewId": view.as_str(),
                    "requestOrdinal": 6,
                    "status": "ok",
                    "returnKind": "none",
                    "effectCount": 0,
                }),
            ),
            script_notice(
                &view,
                9,
                script_result(
                    "script-outcome",
                    Some(invocation),
                    view.as_str(),
                    json!(9),
                    false,
                ),
            ),
            script_notice(
                &view,
                10,
                script_result(
                    "script-outcome",
                    Some(other),
                    view.as_str(),
                    json!(2),
                    false,
                ),
            ),
        ];
        let drafts = frozen_conversation_drafts(&rows, &target);
        assert_eq!(drafts.len(), 7);
        assert_eq!(draft_detail(&drafts[0])["type"], "script-request");
        let outcome = draft_detail(&drafts[1]);
        assert_eq!(outcome["requestViewId"], target.as_str());
        assert_eq!(outcome["requestOrdinal"].as_f64(), Some(1.0));
        assert_eq!(outcome["invocationId"], invocation);
        let update = draft_detail(&drafts[2]);
        assert_eq!(update["requestViewId"], target.as_str());
        assert_eq!(update["requestOrdinal"].as_f64(), Some(1.0));
        assert_eq!(update["invocationId"], invocation);
        assert_eq!(draft_detail(&drafts[3])["type"], "script-request");
        let legacy = draft_detail(&drafts[4]);
        assert_eq!(legacy["requestViewId"], target.as_str());
        assert_eq!(legacy["requestOrdinal"].as_f64(), Some(4.0));
        assert!(legacy.get("invocationId").is_none());
        for orphan in [&drafts[5], &drafts[6]] {
            let detail = draft_detail(orphan);
            assert_eq!(detail["requestViewId"], view.as_str());
        }
        assert_eq!(
            draft_detail(&drafts[5])["requestOrdinal"].as_f64(),
            Some(9.0)
        );
        assert_eq!(
            draft_detail(&drafts[6])["requestOrdinal"].as_f64(),
            Some(2.0)
        );
    }

    #[test]
    fn frozen_drafts_reject_cross_switch_and_native_script_correlations() {
        let view = transcript_view_id("41a9eae5-d032-4acd-97d9-411408afc8ae").unwrap();
        let target = transcript_view_id("52b9eae5-d032-4acd-97d9-411408afc8ae").unwrap();
        let invocation = "11111111-1111-4111-8111-111111111111";
        let other = "22222222-2222-4222-8222-222222222222";
        let outcome = |id, ordinal: u64, native| {
            script_result("script-outcome", id, view.as_str(), json!(ordinal), native)
        };
        let update = |id, ordinal: u64, native| {
            script_result("script-update", id, view.as_str(), json!(ordinal), native)
        };
        let rows = vec![
            script_notice(&view, 1, script_request(Some(invocation))),
            agent_switch_row(&view, 2),
            script_notice(&view, 3, outcome(Some(invocation), 1, false)),
            script_notice(&view, 4, update(Some(invocation), 1, false)),
            script_notice(&view, 5, json!({"type": "script-request"})),
            script_notice(&view, 6, outcome(None, 5, true)),
            script_notice(&view, 7, update(None, 5, true)),
            script_notice(&view, 8, script_request(Some(invocation))),
            script_notice(&view, 9, outcome(Some(invocation), 8, true)),
            script_notice(&view, 10, update(Some(invocation), 8, true)),
            script_notice(&view, 11, script_request(Some(other))),
            script_notice(&view, 12, outcome(Some(other), 11, false)),
            script_notice(&view, 13, update(Some(other), 11, false)),
            script_notice(&view, 14, outcome(None, 5, false)),
        ];
        let drafts = frozen_conversation_drafts(&rows, &target);
        assert_eq!(drafts.len(), 14);
        for (draft, source_ordinal) in [
            (&drafts[2], 1),
            (&drafts[3], 1),
            (&drafts[5], 5),
            (&drafts[6], 5),
            (&drafts[8], 8),
            (&drafts[9], 8),
        ] {
            let detail = draft_detail(draft);
            assert_eq!(detail["requestViewId"], view.as_str());
            assert_eq!(
                detail["requestOrdinal"].as_f64(),
                Some(source_ordinal as f64)
            );
        }
        for (draft, expected_ordinal) in [(&drafts[11], 11), (&drafts[12], 11), (&drafts[13], 5)] {
            let detail = draft_detail(draft);
            assert_eq!(detail["requestViewId"], target.as_str());
            assert_eq!(
                detail["requestOrdinal"].as_f64(),
                Some(expected_ordinal as f64)
            );
        }
        assert_eq!(draft_detail(&drafts[11])["invocationId"], other);
        assert_eq!(draft_detail(&drafts[12])["invocationId"], other);
        assert!(draft_detail(&drafts[13]).get("invocationId").is_none());
    }

    #[test]
    fn frozen_drafts_require_same_source_view_for_script_correlations() {
        let view_a = transcript_view_id("41a9eae5-d032-4acd-97d9-411408afc8ae").unwrap();
        let view_b = transcript_view_id("63c9eae5-d032-4acd-97d9-411408afc8ae").unwrap();
        let target = transcript_view_id("52b9eae5-d032-4acd-97d9-411408afc8ae").unwrap();
        let invocation_a = "11111111-1111-4111-8111-111111111111";
        let invocation_b = "22222222-2222-4222-8222-222222222222";
        let rows = vec![
            script_notice(&view_a, 1, script_request(Some(invocation_a))),
            script_notice(
                &view_b,
                1,
                json!({
                    "type": "script-request",
                    "invocationId": invocation_b,
                    "source": {"code": "return 2"},
                    "kind": "ordinary",
                }),
            ),
            script_notice(
                &view_a,
                2,
                script_result(
                    "script-outcome",
                    Some(invocation_b),
                    view_b.as_str(),
                    json!(1),
                    false,
                ),
            ),
            script_notice(
                &view_b,
                2,
                script_result(
                    "script-outcome",
                    Some(invocation_a),
                    view_a.as_str(),
                    json!(1),
                    false,
                ),
            ),
            script_notice(
                &view_a,
                3,
                script_result(
                    "script-outcome",
                    Some(invocation_a),
                    view_a.as_str(),
                    json!(1),
                    false,
                ),
            ),
            script_notice(
                &view_b,
                3,
                script_result(
                    "script-update",
                    Some(invocation_b),
                    view_b.as_str(),
                    json!(1),
                    false,
                ),
            ),
        ];
        let drafts = frozen_conversation_drafts(&rows, &target);
        assert_eq!(drafts.len(), 6);
        let cross_a = draft_detail(&drafts[2]);
        assert_eq!(cross_a["requestViewId"], view_b.as_str());
        assert_eq!(cross_a["requestOrdinal"].as_f64(), Some(1.0));
        let cross_b = draft_detail(&drafts[3]);
        assert_eq!(cross_b["requestViewId"], view_a.as_str());
        assert_eq!(cross_b["requestOrdinal"].as_f64(), Some(1.0));
        let same_a = draft_detail(&drafts[4]);
        assert_eq!(same_a["requestViewId"], target.as_str());
        assert_eq!(same_a["requestOrdinal"].as_f64(), Some(1.0));
        let same_b = draft_detail(&drafts[5]);
        assert_eq!(same_b["requestViewId"], target.as_str());
        assert_eq!(same_b["requestOrdinal"].as_f64(), Some(2.0));
    }

    #[test]
    fn frozen_drafts_remap_proven_historical_watch_to_safe_row_keyed_update() {
        let view = transcript_view_id("41a9eae5-d032-4acd-97d9-411408afc8ae").unwrap();
        let target = transcript_view_id("52b9eae5-d032-4acd-97d9-411408afc8ae").unwrap();
        let control = watch_control(
            view.as_str(),
            2,
            &[("completed", Some("archived")), ("failed", None)],
        );
        let rows = vec![
            script_row(
                &view,
                1,
                LedgerRowData::RunEnded {
                    outcome: RunOutcome::Finished,
                    origin: RunOrigin::Provider,
                    error: None,
                },
            ),
            script_notice(&view, 2, json!({"type": "script-request"})),
            watch_notice(&view, 3, 2, control),
        ];
        let drafts = frozen_conversation_drafts(&rows, &target);
        assert_eq!(drafts.len(), 2);
        assert_eq!(draft_detail(&drafts[0])["type"], "script-request");
        let watch = draft_detail(&drafts[1]);
        assert_eq!(watch["type"], "script-update");
        assert_eq!(watch["kind"], "watch");
        assert_eq!(watch["status"], "error");
        assert_eq!(watch["code"], "WATCH_MEMBER_FAILED");
        assert_eq!(watch["count"].as_f64(), Some(2.0));
        assert_eq!(watch["requestViewId"], target.as_str());
        assert_eq!(watch["requestOrdinal"].as_f64(), Some(1.0));
        assert_eq!(
            watch["updateId"],
            format!("legacy-watch:{}:2", target.as_str())
        );
        assert!(watch.get("invocationId").is_none());
        assert!(watch.get("nativeResultInput").is_none());
        assert_eq!(draft_message(&drafts[1]), "Script update recorded.");
        assert!(!draft_message(&drafts[1]).contains("garcon-script-result"));
        assert!(!draft_message(&drafts[1]).contains("synthetic-private-watch-return"));

        let destination = destination_rows(&target, &drafts);
        let messages = crate::presentation::ledger_rows_to_messages("ledger", &destination);
        assert_eq!(messages.len(), 2);
        let request = serde_json::to_value(&messages[0]).unwrap();
        assert_eq!(request["type"], "garcon-script-tool-use");
        assert_eq!(
            request["toolId"],
            format!("garcon-script:legacy:{}:1", target.as_str())
        );
        let update = serde_json::to_value(&messages[1]).unwrap();
        assert_eq!(update["type"], "garcon-script-update");
        assert_eq!(update["kind"], "watch");
        assert_eq!(update["status"], "error");
        assert_eq!(update["code"], "WATCH_MEMBER_FAILED");
        assert_eq!(update["count"].as_f64(), Some(2.0));
        assert_eq!(
            update["toolId"],
            format!("garcon-script:legacy:{}:1", target.as_str())
        );
        assert_eq!(
            update["updateId"],
            format!("legacy-watch:{}:2", target.as_str())
        );
        let rendered = serde_json::to_string(&messages).unwrap();
        assert!(!rendered.contains("synthetic-private-watch-return"));
        assert!(!rendered.contains("garcon-script-result"));
    }

    #[test]
    fn frozen_drafts_suppress_mismatched_watch_frames_and_repeated_copy_stays_safe() {
        let view = transcript_view_id("41a9eae5-d032-4acd-97d9-411408afc8ae").unwrap();
        let target = transcript_view_id("52b9eae5-d032-4acd-97d9-411408afc8ae").unwrap();
        let third = transcript_view_id("63c9eae5-d032-4acd-97d9-411408afc8ae").unwrap();
        let mismatched = watch_control(view.as_str(), 9, &[("completed", None)]);
        let empty = watch_control(view.as_str(), 1, &[]);
        let rows = vec![
            script_notice(&view, 1, json!({"type": "script-request"})),
            watch_notice(&view, 2, 1, mismatched),
            watch_notice(&view, 3, 1, empty),
        ];
        let drafts = frozen_conversation_drafts(&rows, &target);
        assert_eq!(drafts.len(), 3);
        for draft in &drafts[1..] {
            assert_eq!(draft_detail(draft)["type"], "script-outcome");
            assert_eq!(draft_detail(draft)["requestViewId"], target.as_str());
            assert_eq!(draft_detail(draft)["requestOrdinal"].as_f64(), Some(1.0));
            assert_eq!(draft_message(draft), "Script update recorded.");
            assert!(!draft_message(draft).contains("garcon-script-result"));
            assert!(!draft_message(draft).contains("synthetic-private-watch-return"));
        }
        let destination = destination_rows(&target, &drafts);
        let messages = crate::presentation::ledger_rows_to_messages("ledger", &destination);
        assert_eq!(messages.len(), 1);
        assert!(matches!(&messages[0], ChatMessage::ToolUse(_)));
        let rendered = serde_json::to_string(&messages).unwrap();
        assert!(!rendered.contains("synthetic-private-watch-return"));
        assert!(!rendered.contains("garcon-script-result"));

        let proven = watch_control(view.as_str(), 1, &[("completed", Some("unconfirmed"))]);
        let source = vec![
            script_notice(&view, 1, json!({"type": "script-request"})),
            watch_notice(&view, 2, 1, proven),
        ];
        let first = frozen_conversation_drafts(&source, &target);
        assert_eq!(draft_detail(&first[1])["status"], "unknown");
        assert_eq!(draft_detail(&first[1])["code"], "WATCH_RESULT_UNKNOWN");
        assert_eq!(draft_detail(&first[1])["count"].as_f64(), Some(1.0));
        let first_rows = destination_rows(&target, &first);
        let second = frozen_conversation_drafts(&first_rows, &third);
        assert_eq!(second.len(), 2);
        let repeated = draft_detail(&second[1]);
        assert_eq!(repeated["type"], "script-update");
        assert_eq!(repeated["kind"], "watch");
        assert_eq!(repeated["status"], "unknown");
        assert_eq!(repeated["code"], "WATCH_RESULT_UNKNOWN");
        assert_eq!(repeated["count"].as_f64(), Some(1.0));
        assert_eq!(repeated["requestViewId"], third.as_str());
        assert_eq!(repeated["requestOrdinal"].as_f64(), Some(1.0));
        assert_eq!(
            repeated["updateId"],
            format!("legacy-watch:{}:2", third.as_str())
        );
        assert_eq!(draft_message(&second[1]), "Script update recorded.");
        let third_rows = destination_rows(&third, &second);
        let messages = crate::presentation::ledger_rows_to_messages("ledger", &third_rows);
        assert_eq!(messages.len(), 2);
        let update = serde_json::to_value(&messages[1]).unwrap();
        assert_eq!(update["type"], "garcon-script-update");
        assert_eq!(update["kind"], "watch");
        assert_eq!(update["status"], "unknown");
        assert_eq!(update["code"], "WATCH_RESULT_UNKNOWN");
        assert_eq!(update["count"].as_f64(), Some(1.0));
        assert_eq!(
            update["toolId"],
            format!("garcon-script:legacy:{}:1", third.as_str())
        );
        assert_eq!(
            update["updateId"],
            format!("legacy-watch:{}:2", third.as_str())
        );
    }
}
