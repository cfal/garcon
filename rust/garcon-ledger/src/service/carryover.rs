use std::collections::HashSet;

use futures::{TryStreamExt, pin_mut};
use garcon_contract::{
    chat_row_contracts::{parse_chat_row_content, parse_chat_row_title},
    chat_types::{ChatMessage, TranscriptNoticeMessage},
    transcript_notice_details::{TranscriptNoticeDetail, is_publication_gap_notice_detail},
};
use garcon_js::{clock::to_iso_string, date_parse::date_parse};
use serde_json::{Map, Value};

use super::{TranscriptCommitEvent, TranscriptLedgerService};
use crate::{
    contracts::{LedgerNoticeDetail, LedgerRow, LedgerRowData, LedgerRowDraft, TranscriptViewId},
    projection::message_for_conversation_row,
    sqlite_operations::LedgerResult,
    store::TranscriptReadSignal,
};

pub struct CarryoverNoticeInput<'a> {
    pub title: Option<&'a str>,
    pub content: &'a str,
    pub detail: Option<&'a TranscriptNoticeDetail>,
    pub at: Option<&'a str>,
}

impl TranscriptLedgerService {
    pub async fn carryover_messages(
        &self,
        chat_id: &str,
        excluded_ordinals: &HashSet<u64>,
        signal: Option<TranscriptReadSignal<'_>>,
    ) -> LedgerResult<Vec<ChatMessage>> {
        if let Some(signal) = signal {
            signal.check()?;
        }
        let watermark = self.store.high_watermark(chat_id)?;
        let pages = self.store.row_pages_through(chat_id, &watermark, 1, signal);
        pin_mut!(pages);
        let mut messages = Vec::new();
        let result = async {
            while let Some(page) = pages.try_next().await? {
                for row in page {
                    if let LedgerRowData::Notice {
                        message,
                        detail: LedgerNoticeDetail::Other(detail),
                    } = &row.data
                        && is_publication_gap_notice_detail(detail.as_value())
                    {
                        messages.push(ChatMessage::Notice(TranscriptNoticeMessage {
                            timestamp: row.at,
                            content: message.clone(),
                            detail: Some(TranscriptNoticeDetail::PublicationGap),
                            title: None,
                        }));
                    } else if !excluded_ordinals.contains(&row.ordinal)
                        && let Some(message) = message_for_conversation_row(&row)
                    {
                        messages.push(message);
                    }
                }
            }
            Ok(())
        }
        .await;
        match result {
            Ok(()) => Ok(messages),
            Err(error) => {
                tokio::task::spawn_blocking(move || drop(messages));
                Err(error)
            }
        }
    }

    pub fn append_carryover_notice(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        input: CarryoverNoticeInput<'_>,
    ) -> LedgerResult<LedgerRow> {
        let title = input.title.map(|title| Value::String(title.into()));
        let title = parse_chat_row_title(title.as_ref().unwrap_or(&Value::Null))?;
        let content = Value::String(input.content.into());
        let content = parse_chat_row_content(&content)?;
        let mut detail = match input.detail.map(serde_json::to_value).transpose()? {
            Some(Value::Object(detail)) => detail,
            _ => Map::new(),
        };
        if let Some(title) = title {
            detail.insert("title".into(), Value::String(title.into()));
        }
        let detail = LedgerNoticeDetail::Other(Value::Object(detail).into());
        if let Some(row) = self
            .store
            .find_carryover_notice(chat_id, view_id, content, &detail)?
        {
            return Ok(row);
        }
        let at = match input.at {
            None => to_iso_string(self.clock.now_ms())?,
            Some(candidate) => {
                let watermark = self
                    .store
                    .native_activity_state(chat_id)?
                    .provider_watermark;
                if let Some(floor) = watermark.map(|watermark| watermark.at)
                    && date_parse(candidate)
                        .is_none_or(|at| date_parse(&floor).is_some_and(|floor| at < floor))
                {
                    floor
                } else {
                    candidate.into()
                }
            }
        };
        let mut rows = self.store.append(
            chat_id,
            view_id,
            &[LedgerRowDraft {
                at,
                provider_meta: None,
                data: LedgerRowData::Notice {
                    message: content.into(),
                    detail,
                },
            }],
        )?;
        // INFALLIBLE: one draft appends exactly one row on success.
        let row = rows.pop().expect("appended carryover notice");
        self.notifications.notify(TranscriptCommitEvent::Rows {
            chat_id: chat_id.into(),
            view_id: view_id.clone(),
            rows: vec![row.clone()],
        });
        Ok(row)
    }
}
