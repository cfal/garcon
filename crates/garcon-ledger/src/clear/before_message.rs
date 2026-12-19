use std::pin::pin;

use futures::TryStreamExt;
use garcon_base::event_loop::EventLoopSteps;
use garcon_contract::{
    error_codes::ErrorCode, transcript_notice_details::is_preamble_application_notice_detail,
};
use garcon_interface::domain_error::DomainError;
use garcon_js::json::{Opaque, as_number};
use serde_json::json;

use crate::{
    contracts::{
        LedgerNoticeDetail, LedgerRowData, LedgerRowDraft, TranscriptView, TranscriptViewId,
        project_ledger_agent_command_outcome, project_ledger_ticket_command_outcome,
    },
    preamble_history::PreambleHistoryCollector,
    projection::ScriptCorrelationRemapper,
    sqlite_operations::LedgerResult,
    store::TranscriptReadSignal,
};

use super::{ClearChatEntry, ClearReplacement, TranscriptClearService, session_draft};

impl TranscriptClearService {
    pub(super) async fn prepare_before_message(
        &self,
        chat_id: &str,
        current: &TranscriptView,
        entry: &ClearChatEntry,
        ordinal: u64,
        signal: TranscriptReadSignal<'_>,
    ) -> LedgerResult<ClearReplacement> {
        let store = self.0.ledger.store();
        let watermark = store.high_watermark(chat_id)?;
        if ordinal == 0 || ordinal > watermark.ordinal {
            return Err(invalid_target().into());
        }
        let target_rows = store
            .page(chat_id, &current.view_id, 2, Some(ordinal + 1))?
            .rows;
        if !target_rows.last().is_some_and(|row| {
            row.ordinal == ordinal && matches!(row.data, LedgerRowData::UserInput { .. })
        }) {
            return Err(invalid_target().into());
        }
        let retained_start = match target_rows.as_slice() {
            [previous, _]
                if matches!(&previous.data,
                LedgerRowData::Notice { detail: LedgerNoticeDetail::Other(detail), .. }
                if is_preamble_application_notice_detail(detail)) =>
            {
                previous.ordinal
            }
            _ => ordinal,
        };
        let session = store.current_session(chat_id)?;
        let mut collector = PreambleHistoryCollector::default();
        let mut retained = Vec::new();
        let mut steps = EventLoopSteps::new("ledger-clear-before");
        let scan_start = if session.is_some() {
            retained_start.min(current.content_start_ordinal)
        } else {
            retained_start
        };
        let mut pages =
            pin!(store.row_pages_through(chat_id, &watermark, scan_start, Some(signal)));
        while let Some(page) = pages.try_next().await? {
            for row in page {
                signal.check()?;
                if session.is_some() && row.ordinal >= current.content_start_ordinal {
                    collector.add_row(&row)?;
                }
                if row.ordinal >= retained_start {
                    retained.push((
                        row.ordinal,
                        LedgerRowDraft {
                            at: row.at,
                            provider_meta: row.provider_meta,
                            data: row.data,
                        },
                    ));
                }
                steps.next().await;
            }
        }
        self.flush_boundary(chat_id, entry).await?;
        let removed_evidence = collector.finish_before(retained_start)?;
        let retained_frozen_count = current.content_start_ordinal.saturating_sub(retained_start);
        let mut support = session
            .filter(|session| session.ordinal < retained_start || !removed_evidence.is_empty())
            .map(|session| session_draft(session, &removed_evidence));
        let has_support = support.is_some();
        let view_id = store.new_view_id()?;
        let mut drafts = Vec::with_capacity(retained.len() + usize::from(has_support));
        let mut correlation = CommandCorrelation {
            original: &current.view_id,
            replacement: &view_id,
            retained_start,
            through: watermark.ordinal,
            retained_frozen_count,
            has_support,
            scripts: ScriptCorrelationRemapper::default(),
        };
        for (index, (source_ordinal, mut draft)) in retained.into_iter().enumerate() {
            signal.check()?;
            if index as u64 == retained_frozen_count
                && let Some(support) = support.take()
            {
                drafts.push(support);
            }
            let retained_index = index as u64;
            let destination_ordinal = retained_index
                + 1
                + u64::from(has_support && retained_index >= retained_frozen_count);
            correlation.remap(&mut draft, source_ordinal, destination_ordinal);
            drafts.push(draft);
            steps.next().await;
        }
        if let Some(support) = support {
            drafts.push(support);
        }
        signal.check()?;
        Ok(ClearReplacement {
            view_id,
            content_start_ordinal: retained_frozen_count + 1,
            rows: drafts,
        })
    }
}

struct CommandCorrelation<'a> {
    original: &'a TranscriptViewId,
    replacement: &'a TranscriptViewId,
    retained_start: u64,
    through: u64,
    retained_frozen_count: u64,
    has_support: bool,
    scripts: ScriptCorrelationRemapper,
}

impl CommandCorrelation<'_> {
    fn remap(&mut self, draft: &mut LedgerRowDraft, source_ordinal: u64, destination_ordinal: u64) {
        match &mut draft.data {
            LedgerRowData::AgentSwitch { .. } => self.scripts.start_segment(),
            LedgerRowData::Notice {
                message,
                detail: LedgerNoticeDetail::Other(detail),
            } => {
                if !self.scripts.remap_script_notice(
                    self.original.as_str(),
                    source_ordinal,
                    detail,
                    message,
                    self.replacement,
                    destination_ordinal,
                ) {
                    self.remap_agent_or_ticket(detail);
                }
            }
            _ => {}
        }
    }

    fn remap_agent_or_ticket(&self, detail: &mut Opaque) {
        let correlated = project_ledger_agent_command_outcome(detail).is_some()
            || project_ledger_ticket_command_outcome(detail).is_some();
        if detail["requestViewId"].as_str() != Some(self.original.as_str()) || !correlated {
            return;
        }
        let Some(ordinal) = as_number(&detail["requestOrdinal"])
            .map(|ordinal| ordinal as u64)
            .filter(|ordinal| (self.retained_start..=self.through).contains(ordinal))
        else {
            return;
        };
        let retained_index = ordinal - self.retained_start;
        let new_ordinal = retained_index
            + 1
            + u64::from(self.has_support && retained_index >= self.retained_frozen_count);
        let mut wire = std::mem::take(detail).into_value();
        wire["requestViewId"] = json!(self.replacement);
        wire["requestOrdinal"] = json!(new_ordinal);
        *detail = wire.into();
    }
}

fn invalid_target() -> DomainError {
    DomainError::new(
        ErrorCode::VALIDATION_FAILED,
        "Clear before message requires a user message in the confirmed transcript.",
        422,
        false,
    )
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;
    use crate::tests::{
        agent_switch_detail, draft_detail, draft_message, script_request, script_result,
        watch_control, watch_result_detail,
    };

    const ORIGINAL: &str = "41a9eae5-d032-4acd-97d9-411408afc8ae";
    const REPLACEMENT: &str = "52b9eae5-d032-4acd-97d9-411408afc8ae";
    const OTHER_VIEW: &str = "63c9eae5-d032-4acd-97d9-411408afc8ae";
    const INVOCATION: &str = "11111111-1111-4111-8111-111111111111";
    const OTHER_INVOCATION: &str = "22222222-2222-4222-8222-222222222222";

    fn notice_draft(detail: Value) -> LedgerRowDraft {
        notice_draft_with_message("Script", detail)
    }

    fn notice_draft_with_message(message: &str, detail: Value) -> LedgerRowDraft {
        LedgerRowDraft {
            at: "2026-11-28T09:00:00.000Z".into(),
            provider_meta: None,
            data: LedgerRowData::Notice {
                message: message.into(),
                detail: LedgerNoticeDetail::Other(detail.into()),
            },
        }
    }

    fn agent_switch_draft() -> LedgerRowDraft {
        LedgerRowDraft {
            at: "2026-11-28T09:00:00.000Z".into(),
            provider_meta: None,
            data: LedgerRowData::AgentSwitch {
                detail: agent_switch_detail(),
            },
        }
    }

    fn apply(
        drafts: &mut [LedgerRowDraft],
        retained_start: u64,
        retained_frozen_count: u64,
        has_support: bool,
    ) {
        let original = TranscriptViewId(ORIGINAL.into());
        let replacement = TranscriptViewId(REPLACEMENT.into());
        let mut correlation = CommandCorrelation {
            original: &original,
            replacement: &replacement,
            retained_start,
            through: retained_start + drafts.len() as u64 - 1,
            retained_frozen_count,
            has_support,
            scripts: ScriptCorrelationRemapper::default(),
        };
        for (index, draft) in drafts.iter_mut().enumerate() {
            let retained_index = index as u64;
            let destination_ordinal = retained_index
                + 1
                + u64::from(has_support && retained_index >= retained_frozen_count);
            correlation.remap(draft, retained_start + retained_index, destination_ordinal);
        }
    }

    #[test]
    fn remaps_script_correlations_from_preceding_requests_when_clear_before_replaces_the_view() {
        for invocation in [Some(INVOCATION), None] {
            for kind in ["script-outcome", "script-update"] {
                let mut drafts = vec![
                    notice_draft(json!({"type": "chat-id-request"})),
                    notice_draft(json!({"type": "chat-id-request"})),
                    notice_draft(script_request(invocation)),
                    notice_draft(script_result(kind, invocation, ORIGINAL, json!(5), false)),
                ];
                apply(&mut drafts, 3, 0, true);
                assert_eq!(draft_detail(&drafts[2])["type"], "script-request");
                assert!(draft_detail(&drafts[2]).get("requestViewId").is_none());
                let result = draft_detail(&drafts[3]);
                assert_eq!(result["requestViewId"], REPLACEMENT);
                assert_eq!(result["requestOrdinal"].as_f64(), Some(4.0));
                match invocation {
                    Some(id) => assert_eq!(result["invocationId"], id),
                    None => assert!(result.get("invocationId").is_none()),
                }
            }
        }
    }

    #[test]
    fn does_not_remap_script_correlations_from_future_or_non_script_requests() {
        let mut future = vec![
            notice_draft(script_result(
                "script-outcome",
                Some(INVOCATION),
                ORIGINAL,
                json!(6),
                false,
            )),
            notice_draft(script_request(Some(INVOCATION))),
        ];
        apply(&mut future, 5, 0, false);
        let detail = draft_detail(&future[0]);
        assert_eq!(detail["requestViewId"], ORIGINAL);
        assert_eq!(detail["requestOrdinal"].as_f64(), Some(6.0));

        let mut non_script = vec![
            notice_draft(json!({"type": "chat-id-request"})),
            notice_draft(script_result(
                "script-outcome",
                None,
                ORIGINAL,
                json!(5),
                false,
            )),
        ];
        apply(&mut non_script, 5, 0, false);
        let detail = draft_detail(&non_script[1]);
        assert_eq!(detail["requestViewId"], ORIGINAL);
        assert_eq!(detail["requestOrdinal"].as_f64(), Some(5.0));
    }

    #[test]
    fn does_not_remap_malformed_or_fractional_script_requests() {
        let malformed = json!({
            "type": "script-request",
            "invocationId": INVOCATION,
            "source": {"code": "return 1"},
        });
        let mut drafts = vec![
            notice_draft(malformed.clone()),
            notice_draft(script_result(
                "script-outcome",
                Some(INVOCATION),
                ORIGINAL,
                json!(5),
                false,
            )),
        ];
        apply(&mut drafts, 5, 0, false);
        assert_eq!(draft_detail(&drafts[0]), &malformed);
        let detail = draft_detail(&drafts[1]);
        assert_eq!(detail["requestViewId"], ORIGINAL);
        assert_eq!(detail["requestOrdinal"].as_f64(), Some(5.0));

        for ordinal in [json!(5.5), json!("5")] {
            let mut drafts = vec![
                notice_draft(script_request(Some(INVOCATION))),
                notice_draft(script_result(
                    "script-update",
                    Some(INVOCATION),
                    ORIGINAL,
                    ordinal.clone(),
                    false,
                )),
            ];
            apply(&mut drafts, 5, 0, false);
            let detail = draft_detail(&drafts[1]);
            assert_eq!(detail["requestViewId"], ORIGINAL);
            assert_eq!(detail["requestOrdinal"], ordinal);
        }
    }

    #[test]
    fn does_not_remap_script_correlations_across_agent_switch() {
        let mut drafts = vec![
            notice_draft(script_request(Some(INVOCATION))),
            agent_switch_draft(),
            notice_draft(script_result(
                "script-outcome",
                Some(INVOCATION),
                ORIGINAL,
                json!(5),
                false,
            )),
            notice_draft(script_result(
                "script-update",
                Some(INVOCATION),
                ORIGINAL,
                json!(5),
                false,
            )),
            notice_draft(script_request(Some(OTHER_INVOCATION))),
            notice_draft(script_result(
                "script-outcome",
                Some(OTHER_INVOCATION),
                ORIGINAL,
                json!(9),
                false,
            )),
        ];
        apply(&mut drafts, 5, 0, false);
        for draft in [&drafts[2], &drafts[3]] {
            let detail = draft_detail(draft);
            assert_eq!(detail["requestViewId"], ORIGINAL);
            assert_eq!(detail["requestOrdinal"].as_f64(), Some(5.0));
        }
        let remapped = draft_detail(&drafts[5]);
        assert_eq!(remapped["requestViewId"], REPLACEMENT);
        assert_eq!(remapped["requestOrdinal"].as_f64(), Some(5.0));
    }

    #[test]
    fn does_not_remap_mismatched_or_other_view_script_correlations() {
        let mut mismatched = vec![
            notice_draft(script_request(Some(INVOCATION))),
            notice_draft(script_result(
                "script-outcome",
                Some(OTHER_INVOCATION),
                ORIGINAL,
                json!(5),
                false,
            )),
            notice_draft(script_result(
                "script-update",
                None,
                ORIGINAL,
                json!(5),
                false,
            )),
            notice_draft(script_result(
                "script-outcome",
                Some(INVOCATION),
                OTHER_VIEW,
                json!(5),
                false,
            )),
        ];
        apply(&mut mismatched, 5, 0, false);
        for (draft, view) in [
            (&mismatched[1], ORIGINAL),
            (&mismatched[2], ORIGINAL),
            (&mismatched[3], OTHER_VIEW),
        ] {
            let detail = draft_detail(draft);
            assert_eq!(detail["requestViewId"], view);
            assert_eq!(detail["requestOrdinal"].as_f64(), Some(5.0));
        }

        let mut legacy_request_with_id_result = vec![
            notice_draft(script_request(None)),
            notice_draft(script_result(
                "script-outcome",
                Some(INVOCATION),
                ORIGINAL,
                json!(5),
                false,
            )),
        ];
        apply(&mut legacy_request_with_id_result, 5, 0, false);
        let detail = draft_detail(&legacy_request_with_id_result[1]);
        assert_eq!(detail["requestViewId"], ORIGINAL);
        assert_eq!(detail["requestOrdinal"].as_f64(), Some(5.0));
    }

    #[test]
    fn does_not_remap_native_result_input_script_correlations() {
        for kind in ["script-outcome", "script-update"] {
            for (request_id, result_id) in [(None, None), (Some(INVOCATION), Some(INVOCATION))] {
                let mut drafts = vec![
                    notice_draft(script_request(request_id)),
                    notice_draft(script_result(kind, result_id, ORIGINAL, json!(5), true)),
                ];
                apply(&mut drafts, 5, 0, false);
                let detail = draft_detail(&drafts[1]);
                assert_eq!(detail["requestViewId"], ORIGINAL);
                assert_eq!(detail["requestOrdinal"].as_f64(), Some(5.0));
                assert_eq!(detail["nativeResultInput"], json!(true));
            }
        }
    }

    #[test]
    fn remaps_proven_historical_watch_to_safe_row_keyed_update() {
        let control = watch_control(
            ORIGINAL,
            5,
            &[("completed", Some("archived")), ("failed", None)],
        );
        let mut drafts = vec![
            notice_draft(json!({"type": "chat-id-request"})),
            notice_draft(script_request(None)),
            notice_draft_with_message(&control, watch_result_detail(ORIGINAL, 5)),
        ];
        apply(&mut drafts, 4, 0, true);
        let watch = draft_detail(&drafts[2]);
        assert_eq!(watch["type"], "script-update");
        assert_eq!(watch["kind"], "watch");
        assert_eq!(watch["status"], "error");
        assert_eq!(watch["code"], "WATCH_MEMBER_FAILED");
        assert_eq!(watch["count"].as_f64(), Some(2.0));
        assert_eq!(watch["requestViewId"], REPLACEMENT);
        assert_eq!(watch["requestOrdinal"].as_f64(), Some(3.0));
        assert_eq!(watch["updateId"], format!("legacy-watch:{REPLACEMENT}:4"));
        assert!(watch.get("invocationId").is_none());
        assert!(watch.get("nativeResultInput").is_none());
        assert_eq!(draft_message(&drafts[2]), "Script update recorded.");
        assert!(!draft_message(&drafts[2]).contains("garcon-script-result"));
        assert!(!draft_message(&drafts[2]).contains("synthetic-private-watch-return"));
    }

    #[test]
    fn clear_suppresses_mismatched_watch_frames_and_remaps_repeated_safe_evidence() {
        let mismatched = watch_control(OTHER_VIEW, 5, &[("completed", None)]);
        let empty = watch_control(ORIGINAL, 5, &[]);
        let mut drafts = vec![
            notice_draft(script_request(None)),
            notice_draft_with_message(&mismatched, watch_result_detail(ORIGINAL, 5)),
            notice_draft_with_message(&empty, watch_result_detail(ORIGINAL, 5)),
        ];
        apply(&mut drafts, 5, 0, false);
        for draft in &drafts[1..] {
            let detail = draft_detail(draft);
            assert_eq!(detail["type"], "script-outcome");
            assert_eq!(detail["requestViewId"], REPLACEMENT);
            assert_eq!(detail["requestOrdinal"].as_f64(), Some(1.0));
            assert_eq!(draft_message(draft), "Script update recorded.");
            assert!(!draft_message(draft).contains("garcon-script-result"));
            assert!(!draft_message(draft).contains("synthetic-private-watch-return"));
        }

        let mut repeated = vec![
            notice_draft(script_request(None)),
            notice_draft_with_message(
                "Script update recorded.",
                json!({
                    "type": "script-update",
                    "requestViewId": ORIGINAL,
                    "requestOrdinal": 5,
                    "updateId": format!("legacy-watch:{ORIGINAL}:6"),
                    "kind": "watch",
                    "status": "unknown",
                    "count": 1,
                    "code": "WATCH_RESULT_UNKNOWN",
                }),
            ),
        ];
        apply(&mut repeated, 5, 0, false);
        let detail = draft_detail(&repeated[1]);
        assert_eq!(detail["type"], "script-update");
        assert_eq!(detail["kind"], "watch");
        assert_eq!(detail["status"], "unknown");
        assert_eq!(detail["code"], "WATCH_RESULT_UNKNOWN");
        assert_eq!(detail["count"].as_f64(), Some(1.0));
        assert_eq!(detail["requestViewId"], REPLACEMENT);
        assert_eq!(detail["requestOrdinal"].as_f64(), Some(1.0));
        assert_eq!(detail["updateId"], format!("legacy-watch:{REPLACEMENT}:2"));
        assert_eq!(draft_message(&repeated[1]), "Script update recorded.");
    }
}
