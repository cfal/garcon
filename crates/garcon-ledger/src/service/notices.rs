use garcon_base::event_loop::EventLoopSteps;
use garcon_contract::{
    chat_row_contracts::{parse_chat_row_content, parse_chat_row_title},
    script_result::{ScriptOutcomeStored, ScriptResultStatus},
    transcript_notice_details::TranscriptNoticeDetail,
};
use garcon_js::{clock::to_iso_string, date_parse::date_parse, json::Opaque};
use serde_json::Value;

use crate::{
    contracts::{
        AppendSelectionChangeNoticeResult, LedgerNoticeDetail,
        LedgerPreambleSelectionChangedNoticeDetail, LedgerRow, LedgerRowData, LedgerRowDraft,
        TranscriptViewId,
    },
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
    pub fn append_selection_change_notice(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        at: &str,
        detail: &LedgerPreambleSelectionChangedNoticeDetail,
    ) -> LedgerResult<AppendSelectionChangeNoticeResult> {
        let result = self
            .store
            .append_selection_change_notice(chat_id, view_id, at, detail)?;
        if result.inserted {
            self.notifications.notify(TranscriptCommitEvent::Rows {
                chat_id: chat_id.into(),
                view_id: view_id.clone(),
                rows: vec![result.row.clone()],
                queued_input: false,
            });
        }
        Ok(result)
    }

    pub fn append_notice(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        input: TranscriptNoticeInput<'_>,
    ) -> LedgerResult<LedgerRow> {
        let received = matches!(
            input.detail,
            Some(TranscriptNoticeDetail::InterAgentMessageReceived {
                from_run_id: None,
                ..
            })
        );
        let row = self.append_internal_notice(chat_id, view_id, normalize_notice(input)?)?;
        if received {
            for listener in self.input_commits.iter_live() {
                listener(chat_id, view_id);
            }
        }
        Ok(row)
    }

    pub fn append_script_outcome(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        detail: &ScriptOutcomeStored,
    ) -> LedgerResult<LedgerRow> {
        let notice = private_notice(
            script_outcome_summary(detail.status),
            detail.to_detail_value(),
            None,
        )?;
        self.append_internal_notice(chat_id, view_id, notice)
    }

    pub fn append_script_outcomes(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        details: &[ScriptOutcomeStored],
    ) -> LedgerResult<Vec<LedgerRow>> {
        if details.is_empty() {
            return Ok(Vec::new());
        }
        let at = self.notice_at(chat_id, None)?;
        let drafts = details
            .iter()
            .map(|detail| {
                let notice = private_notice(
                    script_outcome_summary(detail.status),
                    detail.to_detail_value(),
                    None,
                )?;
                Ok(notice_draft(at.clone(), notice))
            })
            .collect::<LedgerResult<Vec<_>>>()?;
        self.append_notice_drafts(chat_id, view_id, drafts)
    }

    pub async fn append_carryover_notice(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        input: TranscriptNoticeInput<'_>,
    ) -> LedgerResult<LedgerRow> {
        self.append_carryover_notice_in_steps(
            chat_id,
            view_id,
            input,
            EventLoopSteps::new("ledger:find-carryover-notice"),
        )
        .await
    }

    async fn append_carryover_notice_in_steps(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        input: TranscriptNoticeInput<'_>,
        mut steps: EventLoopSteps,
    ) -> LedgerResult<LedgerRow> {
        let notice = normalize_notice(input)?;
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

    fn notice_at(&self, chat_id: &str, at: Option<&str>) -> LedgerResult<String> {
        let at = match at {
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
        Ok(at)
    }

    fn append_notice_drafts(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        drafts: Vec<LedgerRowDraft>,
    ) -> LedgerResult<Vec<LedgerRow>> {
        let rows = self.store.append(chat_id, view_id, &drafts)?;
        if !rows.is_empty() {
            self.notifications.notify(TranscriptCommitEvent::Rows {
                chat_id: chat_id.into(),
                view_id: view_id.clone(),
                rows: rows.clone(),
                queued_input: false,
            });
        }
        Ok(rows)
    }

    fn append_internal_notice(
        &self,
        chat_id: &str,
        view_id: &TranscriptViewId,
        input: NormalizedNotice<'_>,
    ) -> LedgerResult<LedgerRow> {
        let at = self.notice_at(chat_id, input.at)?;
        let mut rows =
            self.append_notice_drafts(chat_id, view_id, vec![notice_draft(at, input)])?;
        let row = rows.pop().expect("materialized notice");
        Ok(row)
    }
}

fn script_outcome_summary(status: ScriptResultStatus) -> &'static str {
    match status {
        ScriptResultStatus::Ok => "Script completed.",
        ScriptResultStatus::Error => "Script failed.",
        ScriptResultStatus::Unknown => "Script outcome is unknown.",
    }
}

fn private_notice<'a>(
    content: &'a str,
    detail: Value,
    at: Option<&'a str>,
) -> LedgerResult<NormalizedNotice<'a>> {
    parse_chat_row_content(&Value::String(content.into()))?;
    let Value::Object(detail) = detail else {
        return Err("Transcript notice detail must be an object".into());
    };
    Ok(NormalizedNotice {
        content,
        detail: Value::Object(detail).into(),
        at,
    })
}

fn notice_draft(at: String, notice: NormalizedNotice<'_>) -> LedgerRowDraft {
    LedgerRowDraft {
        at,
        provider_meta: None,
        data: LedgerRowData::Notice {
            message: notice.content.into(),
            detail: LedgerNoticeDetail::Other(notice.detail),
        },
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, rc::Rc};

    use crate::{
        contracts::transcript_view_id,
        errors::LedgerError,
        service::TranscriptLedgerServiceOptions,
        store::{InitializeViewInput, StageViewInput, TranscriptLedgerStore},
    };

    fn per_batch_steps() -> EventLoopSteps {
        let now = Cell::new(0.0);
        EventLoopSteps::with_clock("test:carryover-notice", move || {
            now.set(now.get() + 11.0);
            now.get()
        })
    }

    fn summary() -> TranscriptNoticeInput<'static> {
        TranscriptNoticeInput {
            title: Some("Handoff summary"),
            content: "Synthetic summary",
            detail: Some(&TranscriptNoticeDetail::HandoffSummary),
            at: None,
        }
    }

    #[test]
    fn keeps_a_notice_at_or_after_a_provider_floor_written_in_any_date_parse_form() {
        for floor in [
            "2026-01-02T00:00:00",
            "2026-01-02",
            "Fri, 02 Jan 2026 00:00:00 GMT",
        ] {
            assert_eq!(
                timestamp_at_or_after("2026-01-01T00:00:00.000Z", Some(floor)),
                floor,
                "{floor}"
            );
            assert_eq!(
                timestamp_at_or_after("2026-01-03T00:00:00.000Z", Some(floor)),
                "2026-01-03T00:00:00.000Z",
                "{floor}"
            );
        }
        let floor = Some("2026-01-02T00:00:00.000Z");
        assert_eq!(
            timestamp_at_or_after("Sat, 03 Jan 2026 00:00:00 GMT", floor),
            "Sat, 03 Jan 2026 00:00:00 GMT"
        );
        assert_eq!(
            timestamp_at_or_after("not a time", floor),
            "2026-01-02T00:00:00.000Z"
        );
        assert_eq!(timestamp_at_or_after("not a time", None), "not a time");
    }

    #[tokio::test]
    async fn rechecks_both_the_tail_and_view_after_a_carryover_notice_batch_yields() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let root = tempfile::tempdir().unwrap();
                let store = Rc::new(
                    TranscriptLedgerStore::new_managed(
                        root.path().to_str().unwrap(),
                        Default::default(),
                    )
                    .unwrap(),
                );
                let service = TranscriptLedgerService::new(
                    store.clone(),
                    TranscriptLedgerServiceOptions::default(),
                );
                let view = transcript_view_id("original").unwrap();
                let replacement = transcript_view_id("replacement").unwrap();
                let filler = LedgerRowDraft {
                    at: "2026-11-28T09:00:00.000Z".into(),
                    provider_meta: None,
                    data: LedgerRowData::Notice {
                        message: "Unrelated".into(),
                        detail: LedgerNoticeDetail::Other(serde_json::json!({}).into()),
                    },
                };
                let pin = store.pin_chat_for_test("chat").await.unwrap();
                store
                    .initialize_current_view(
                        "chat",
                        InitializeViewInput {
                            view_id: Some(view.clone()),
                            content_start_ordinal: 1,
                            rows: &vec![filler; (NOTICE_SCAN_ROWS + 1) as usize],
                        },
                    )
                    .unwrap();
                drop(pin);
                let mut staged = store
                    .stage_view_for_test(
                        "chat",
                        StageViewInput {
                            view_id: replacement,
                            content_start_ordinal: 1,
                            rows: &[],
                        },
                    )
                    .await
                    .unwrap();
                let pin = store.pin_chat_for_test("chat").await.unwrap();

                let pending = service.append_carryover_notice_in_steps(
                    "chat",
                    &view,
                    summary(),
                    per_batch_steps(),
                );
                let mut pending = std::pin::pin!(pending);
                assert!(futures::poll!(pending.as_mut()).is_pending());
                let committed = service.append_notice("chat", &view, summary()).unwrap();
                assert_eq!(pending.await.unwrap(), committed);
                assert_eq!(
                    store.high_watermark("chat").unwrap().ordinal,
                    committed.ordinal
                );

                let pending = service.append_carryover_notice_in_steps(
                    "chat",
                    &view,
                    summary(),
                    per_batch_steps(),
                );
                let mut pending = std::pin::pin!(pending);
                assert!(futures::poll!(pending.as_mut()).is_pending());
                service
                    .replace_managed_current_view(&mut staged, &pin)
                    .unwrap();
                let error = pending.await.unwrap_err();
                assert!(matches!(
                    error.downcast_ref(),
                    Some(LedgerError::StaleView { .. })
                ));
                assert_eq!(store.high_watermark("chat").unwrap().ordinal, 0);
            })
            .await;
    }
}
