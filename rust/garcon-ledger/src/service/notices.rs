use garcon_base::event_loop::EventLoopSteps;
use garcon_contract::{
    chat_row_contracts::{parse_chat_row_content, parse_chat_row_title},
    transcript_notice_details::TranscriptNoticeDetail,
};
use garcon_js::{clock::to_iso_string, date_parse::date_parse, json::Opaque};
use serde_json::Value;

use crate::{
    contracts::{LedgerNoticeDetail, LedgerRow, LedgerRowData, LedgerRowDraft, TranscriptViewId},
    sqlite_operations::LedgerResult,
};

use super::{TranscriptCommitEvent, TranscriptLedgerService};

const NOTICE_SCAN_ROWS: u64 = 64;

pub struct TranscriptNoticeInput<'a> {
    pub title: Option<&'a str>,
    pub content: &'a str,
    pub detail: Option<&'a TranscriptNoticeDetail>,
    pub at: Option<&'a str>,
}

struct NormalizedNotice<'a> {
    content: &'a str,
    detail: Opaque,
    at: Option<&'a str>,
}

fn normalize_notice<'a>(input: TranscriptNoticeInput<'a>) -> LedgerResult<NormalizedNotice<'a>> {
    let title = input.title.map(|title| Value::String(title.into()));
    let title = parse_chat_row_title(title.as_ref().unwrap_or(&Value::Null))?;
    let content = Value::String(input.content.into());
    parse_chat_row_content(&content)?;
    let mut fields = match input.detail.map(serde_json::to_value).transpose()? {
        Some(Value::Object(fields)) => fields,
        Some(_) => return Err("Transcript notice detail must be an object".into()),
        None => Default::default(),
    };
    if let Some(title) = title {
        fields.insert("title".into(), Value::String(title.into()));
    }
    Ok(NormalizedNotice {
        content: input.content,
        detail: Value::Object(fields).into(),
        at: input.at,
    })
}

impl TranscriptLedgerService {
    pub fn append_notice(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        input: TranscriptNoticeInput<'_>,
    ) -> LedgerResult<LedgerRow> {
        self.append_internal_notice(chat_id, view_id, normalize_notice(input)?)
    }

    /// Returns the first identical notice in the current binding, without notifying again.
    pub async fn append_carryover_notice(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        input: TranscriptNoticeInput<'_>,
    ) -> LedgerResult<LedgerRow> {
        let notice = normalize_notice(input)?;
        let mut steps = EventLoopSteps::new("ledger:find-carryover-notice");
        let mut first = 0;
        let mut after = 0;
        let mut found = None;
        while let Some(current) = self
            .store
            .current_view(chat_id)?
            .filter(|view| &view.view_id == view_id)
        {
            if first != current.content_start_ordinal {
                first = current.content_start_ordinal;
                after = first - 1;
                found = None;
            }
            let last = self.store.high_watermark(chat_id)?.ordinal;
            if after == last {
                // No yield between the last comparison and a possible append.
                if let Some(row) = found {
                    return Ok(row);
                }
                break;
            }
            let end = (after + NOTICE_SCAN_ROWS).min(last);
            for row in self
                .store
                .notice_rows_in_range(chat_id, view_id, after, end)?
            {
                if found.is_none()
                    && matches!(&row.data,
                    LedgerRowData::Notice { message, detail: LedgerNoticeDetail::Other(detail) }
                    if message == notice.content && detail == &notice.detail)
                {
                    found = Some(row);
                }
            }
            after = end;
            steps.next().await;
        }
        self.append_internal_notice(chat_id, view_id, notice)
    }

    fn append_internal_notice(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        input: NormalizedNotice<'_>,
    ) -> LedgerResult<LedgerRow> {
        let at = match input.at {
            None => to_iso_string(self.clock.now_ms())?,
            Some(at) => {
                let activity = self.store.native_activity_state(chat_id)?;
                timestamp_at_or_after(
                    at,
                    activity
                        .provider_watermark
                        .as_ref()
                        .map(|row| row.at.as_str()),
                )
                .to_owned()
            }
        };
        let mut rows = self.store.append(
            chat_id,
            view_id,
            &[LedgerRowDraft {
                at,
                provider_meta: None,
                data: LedgerRowData::Notice {
                    message: input.content.into(),
                    detail: LedgerNoticeDetail::Other(input.detail),
                },
            }],
        )?;
        // INFALLIBLE: the append received exactly one draft.
        let row = rows.pop().expect("materialized notice");
        self.notifications.notify(TranscriptCommitEvent::Rows {
            chat_id: chat_id.into(),
            view_id: view_id.clone(),
            rows: vec![row.clone()],
        });
        Ok(row)
    }
}

fn timestamp_at_or_after<'a>(candidate: &'a str, floor: Option<&'a str>) -> &'a str {
    let Some(floor) = floor.filter(|floor| !floor.is_empty()) else {
        return candidate;
    };
    match (date_parse(candidate), date_parse(floor)) {
        (None, _) => floor,
        (Some(at), Some(min)) if at < min => floor,
        _ => candidate,
    }
}
