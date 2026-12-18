use std::sync::LazyLock;

use garcon_base::log::{Logger, ScopedLogger, create_logger};
use garcon_contract::{
    ask_user_question_response::normalize_ask_user_question_decision_response,
    chat_command_contracts::PermissionDecisionResponse,
    chat_types::{
        AgentSwitchMessage, ChatMessage, CliRowMessage, GarconScriptUpdateMessage,
        PermissionCancelledMessage, PermissionExpiredMessage, PermissionRequestMessage,
        PermissionResolvedMessage, ToolResultMessage, ToolUseChatMessage, TranscriptNoticeMessage,
        is_reserved_script_evidence,
    },
    chat_view::TranscriptMessage,
    cli_presentation::is_cli_presentation,
    script::SCRIPT_MAX_CALLS,
    script_frame::{ScriptKind, ScriptSource},
    script_result::{
        SCRIPT_WATCH_FAILED_CODE, SCRIPT_WATCH_MAX_MEMBERS, SCRIPT_WATCH_UNKNOWN_CODE,
        ScriptOutcomeStored, ScriptRequestStored, ScriptResultStatus, ScriptReturnKind,
        ScriptUpdateKind, ScriptUpdateStored, ScriptWatchControl, legacy_tool_id,
        parse_script_watch_control, script_tool_id,
    },
    transcript_notice_details::{TranscriptNoticeDetail, parse_transcript_notice_detail},
};
use garcon_js::Number;
use serde_json::Value;

use crate::{
    contracts::{
        LedgerNoticeDetail, LedgerPermissionLifecycle, LedgerPermissionTool, LedgerRow,
        LedgerRowData, project_ledger_agent_command_outcome, project_ledger_ticket_command_outcome,
    },
    garcon_command_request::is_private_notice_detail,
};

static LOGGER: LazyLock<ScopedLogger> = LazyLock::new(|| create_logger("ledger:presentation"));

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PresentationAudience {
    #[default]
    Redacted,
    InteractiveBrowser,
}

pub fn ledger_rows_to_messages(chat_id: &str, rows: &[LedgerRow]) -> Vec<ChatMessage> {
    ledger_rows_to_messages_for(chat_id, rows, PresentationAudience::Redacted)
}

pub fn ledger_rows_to_messages_for(
    chat_id: &str,
    rows: &[LedgerRow],
    audience: PresentationAudience,
) -> Vec<ChatMessage> {
    rows.iter()
        .filter_map(|row| ledger_row_to_message_for(chat_id, row, audience))
        .collect()
}

pub fn ledger_rows_to_transcript_messages(
    chat_id: &str,
    rows: &[LedgerRow],
) -> Vec<TranscriptMessage> {
    ledger_rows_to_transcript_messages_for(chat_id, rows, PresentationAudience::Redacted)
}

pub fn ledger_rows_to_transcript_messages_for(
    chat_id: &str,
    rows: &[LedgerRow],
    audience: PresentationAudience,
) -> Vec<TranscriptMessage> {
    rows.iter()
        .filter_map(|row| {
            ledger_row_to_message_for(chat_id, row, audience).map(|message| TranscriptMessage {
                ordinal: Number(row.ordinal as f64),
                message,
            })
        })
        .collect()
}

pub fn ledger_row_to_message(chat_id: &str, row: &LedgerRow) -> Option<ChatMessage> {
    ledger_row_to_message_for(chat_id, row, PresentationAudience::Redacted)
}

pub fn ledger_row_to_message_for(
    chat_id: &str,
    row: &LedgerRow,
    audience: PresentationAudience,
) -> Option<ChatMessage> {
    ledger_row_to_message_with_logger(chat_id, row, audience, &*LOGGER)
}

fn ledger_row_to_message_with_logger(
    chat_id: &str,
    row: &LedgerRow,
    audience: PresentationAudience,
    logger: &dyn Logger,
) -> Option<ChatMessage> {
    project(row, audience, || {
        logger.warn(&format!(
        "Omitting stored permission request with a non-tool-use requested tool; chat {chat_id:?}, view {:?}, ordinal {}",
        row.view_id.as_str(), row.ordinal,
    ))
    })
}

fn project_script_request(
    row: &LedgerRow,
    detail: &Value,
    audience: PresentationAudience,
) -> Option<ChatMessage> {
    let stored = ScriptRequestStored::parse_detail_value(detail)?;
    let redacted = audience == PresentationAudience::Redacted;
    let (tool_id, source, kind) = match stored {
        ScriptRequestStored::Current {
            invocation_id,
            source,
            kind,
        } => (script_tool_id(&invocation_id), source, kind),
        ScriptRequestStored::Legacy => (
            legacy_tool_id(row.view_id.as_str(), row.ordinal),
            ScriptSource::Unavailable,
            ScriptKind::Ordinary,
        ),
    };
    Some(ChatMessage::ToolUse(ToolUseChatMessage::GarconScript {
        timestamp: row.at.clone(),
        tool_id,
        source: if redacted {
            ScriptSource::Redacted
        } else {
            source
        },
        kind,
    }))
}

const HISTORICAL_CHILD_TITLE: &str = "Garcon Script child";
const HISTORICAL_WATCH_TITLE: &str = "Garcon Script watch";
const HISTORICAL_IMPORTED_TITLE: &str = "Script";
pub(crate) const SCRIPT_UPDATE_SUMMARY: &str = "Script update recorded.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WatchUpdateFacts {
    pub status: ScriptResultStatus,
    pub count: u32,
    pub code: Option<String>,
}

fn is_historical_child_summary(message: &str) -> bool {
    matches!(
        message,
        "Script child completed."
            | "Script child failed."
            | "Script child was interrupted."
            | "Script child outcome is unavailable."
    )
}

fn child_summary_matches(stored: &ScriptOutcomeStored, message: &str) -> bool {
    match message {
        "Script child completed." => {
            stored.status == ScriptResultStatus::Ok && stored.code.is_none()
        }
        "Script child failed." => {
            stored.status == ScriptResultStatus::Error && stored.code.is_some()
        }
        "Script child was interrupted." => {
            stored.status == ScriptResultStatus::Error
                && stored.code.as_deref() == Some("CHILD_INTERRUPTED")
        }
        "Script child outcome is unavailable." => {
            stored.status == ScriptResultStatus::Unknown
                && stored.code.as_deref() == Some("CHILD_RESULT_UNAVAILABLE")
        }
        _ => false,
    }
}

fn is_legacy_script_outcome(stored: &ScriptOutcomeStored) -> bool {
    stored.invocation_id.is_none()
        && stored.return_kind == ScriptReturnKind::Historical
        && stored.denial_cause.is_none()
        && stored.executor_id.is_none()
}

fn is_proven_historical_child(
    stored: &ScriptOutcomeStored,
    message: &str,
    title: Option<&str>,
) -> bool {
    let local = title == Some(HISTORICAL_CHILD_TITLE) && !stored.native_result_input;
    let imported = title == Some(HISTORICAL_IMPORTED_TITLE) && stored.native_result_input;
    is_legacy_script_outcome(stored)
        && stored.line.is_none()
        && stored.effect_count == 1
        && (local || imported)
        && child_summary_matches(stored, message)
}

fn proven_historical_watch(
    stored: &ScriptOutcomeStored,
    message: &str,
    title: Option<&str>,
) -> Option<ScriptWatchControl> {
    if title != Some(HISTORICAL_WATCH_TITLE)
        || stored.native_result_input
        || !is_legacy_script_outcome(stored)
        || stored.status != ScriptResultStatus::Ok
        || stored.code.is_some()
        || stored.line.is_some()
        || stored.effect_count != 0
    {
        return None;
    }
    let control = parse_script_watch_control(message)?;
    (control.request_view_id == stored.request_view_id
        && control.request_ordinal == stored.request_ordinal)
        .then_some(control)
}

pub(crate) fn historical_watch_evidence(
    detail: &Value,
    message: &str,
) -> Option<ScriptWatchControl> {
    let stored = ScriptOutcomeStored::parse_detail_value(detail)?;
    proven_historical_watch(&stored, message, detail["title"].as_str())
}

pub(crate) fn is_watch_control_notice(detail: &Value, message: &str) -> bool {
    detail["title"].as_str() == Some(HISTORICAL_WATCH_TITLE)
        || message.trim_start().starts_with("<garcon-script-result>")
}

fn is_secondary_candidate(title: Option<&str>, message: &str) -> bool {
    title == Some(HISTORICAL_CHILD_TITLE)
        || title == Some(HISTORICAL_WATCH_TITLE)
        || is_historical_child_summary(message)
}

fn row_keyed_update_id(kind: ScriptUpdateKind, row_view_id: &str, row_ordinal: u64) -> String {
    format!("legacy-{}:{row_view_id}:{row_ordinal}", kind.as_str())
}

fn standalone_script_update(
    row: &LedgerRow,
    request_view_id: &str,
    request_ordinal: u64,
    kind: ScriptUpdateKind,
    status: ScriptResultStatus,
    count: u32,
    code: Option<String>,
) -> ChatMessage {
    ChatMessage::GarconScriptUpdate(GarconScriptUpdateMessage {
        timestamp: row.at.clone(),
        tool_id: legacy_tool_id(row.view_id.as_str(), row.ordinal),
        update_id: row_keyed_update_id(kind, row.view_id.as_str(), row.ordinal),
        kind,
        status,
        count,
        code,
        request_view_id: request_view_id.to_owned(),
        request_ordinal,
    })
}

fn paired_script_update(
    row: &LedgerRow,
    request_view_id: &str,
    request_ordinal: u64,
    kind: ScriptUpdateKind,
    status: ScriptResultStatus,
    count: u32,
    code: Option<String>,
) -> ChatMessage {
    ChatMessage::GarconScriptUpdate(GarconScriptUpdateMessage {
        timestamp: row.at.clone(),
        tool_id: legacy_tool_id(request_view_id, request_ordinal),
        update_id: row_keyed_update_id(kind, row.view_id.as_str(), row.ordinal),
        kind,
        status,
        count,
        code,
        request_view_id: request_view_id.to_owned(),
        request_ordinal,
    })
}

fn is_proven_imported_child_update(stored: &ScriptUpdateStored) -> bool {
    if stored.kind != ScriptUpdateKind::Child
        || stored.invocation_id.is_some()
        || stored.count != 1
        || stored.code.is_none()
    {
        return false;
    }
    let Some(index) = stored.update_id.strip_prefix("child:") else {
        return false;
    };
    let Ok(parsed) = index.parse::<u32>() else {
        return false;
    };
    usize::try_from(parsed).is_ok_and(|index| index < SCRIPT_MAX_CALLS)
        && format!("child:{parsed}") == stored.update_id
}

pub(crate) fn safe_watch_update_facts(
    stored: &ScriptUpdateStored,
    row_view_id: &str,
    row_ordinal: u64,
) -> Option<WatchUpdateFacts> {
    if stored.invocation_id.is_some()
        || stored.native_result_input
        || stored.kind != ScriptUpdateKind::Watch
        || stored.update_id
            != row_keyed_update_id(ScriptUpdateKind::Watch, row_view_id, row_ordinal)
    {
        return None;
    }
    let max = u32::try_from(SCRIPT_WATCH_MAX_MEMBERS).ok()?;
    if !(1..=max).contains(&stored.count) {
        return None;
    }
    let valid = match stored.status {
        ScriptResultStatus::Ok => stored.code.is_none(),
        ScriptResultStatus::Error => stored.code.as_deref() == Some(SCRIPT_WATCH_FAILED_CODE),
        ScriptResultStatus::Unknown => stored.code.as_deref() == Some(SCRIPT_WATCH_UNKNOWN_CODE),
    };
    valid.then(|| WatchUpdateFacts {
        status: stored.status,
        count: stored.count,
        code: stored.code.clone(),
    })
}

pub(crate) fn safe_watch_update_detail(
    request_view_id: &str,
    request_ordinal: u64,
    row_view_id: &str,
    row_ordinal: u64,
    facts: &WatchUpdateFacts,
) -> Value {
    ScriptUpdateStored {
        invocation_id: None,
        request_view_id: request_view_id.to_owned(),
        request_ordinal,
        update_id: row_keyed_update_id(ScriptUpdateKind::Watch, row_view_id, row_ordinal),
        kind: ScriptUpdateKind::Watch,
        status: facts.status,
        count: facts.count,
        code: facts.code.clone(),
        native_result_input: false,
    }
    .to_detail_value()
}

fn project_script_outcome(
    row: &LedgerRow,
    message: &str,
    detail: &Value,
    audience: PresentationAudience,
) -> Option<ChatMessage> {
    let stored = ScriptOutcomeStored::parse_detail_value(detail)?;
    let title = detail["title"].as_str();
    if is_proven_historical_child(&stored, message, title) {
        if stored.native_result_input {
            if stored.status == ScriptResultStatus::Ok {
                return None;
            }
            return Some(standalone_script_update(
                row,
                &stored.request_view_id,
                stored.request_ordinal,
                ScriptUpdateKind::Child,
                stored.status,
                stored.effect_count,
                stored.code.clone(),
            ));
        }
        return Some(paired_script_update(
            row,
            &stored.request_view_id,
            stored.request_ordinal,
            ScriptUpdateKind::Child,
            stored.status,
            stored.effect_count,
            stored.code.clone(),
        ));
    }
    if let Some(watch) = proven_historical_watch(&stored, message, title) {
        return Some(paired_script_update(
            row,
            &stored.request_view_id,
            stored.request_ordinal,
            ScriptUpdateKind::Watch,
            watch.status,
            watch.count,
            watch.code,
        ));
    }
    if is_secondary_candidate(title, message) || stored.native_result_input {
        return None;
    }
    let tool_id = match &stored.invocation_id {
        Some(invocation_id) => script_tool_id(invocation_id),
        None => legacy_tool_id(&stored.request_view_id, stored.request_ordinal),
    };
    let content = stored.result_content(audience == PresentationAudience::Redacted);
    Some(ChatMessage::ToolResult(ToolResultMessage::script_result(
        row.at.clone(),
        tool_id,
        &content,
    )?))
}

fn project_script_update(row: &LedgerRow, detail: &Value) -> Option<ChatMessage> {
    let stored = ScriptUpdateStored::parse_detail_value(detail)?;
    if stored.native_result_input {
        if stored.status == ScriptResultStatus::Ok || !is_proven_imported_child_update(&stored) {
            return None;
        }
        return Some(standalone_script_update(
            row,
            &stored.request_view_id,
            stored.request_ordinal,
            stored.kind,
            stored.status,
            stored.count,
            stored.code,
        ));
    }
    if stored.invocation_id.is_none() {
        let facts = safe_watch_update_facts(&stored, row.view_id.as_str(), row.ordinal)?;
        return Some(paired_script_update(
            row,
            &stored.request_view_id,
            stored.request_ordinal,
            ScriptUpdateKind::Watch,
            facts.status,
            facts.count,
            facts.code,
        ));
    }
    Some(ChatMessage::GarconScriptUpdate(GarconScriptUpdateMessage {
        timestamp: row.at.clone(),
        tool_id: stored.tool_id(),
        update_id: stored.update_id,
        kind: stored.kind,
        status: stored.status,
        count: stored.count,
        code: stored.code,
        request_view_id: stored.request_view_id,
        request_ordinal: stored.request_ordinal,
    }))
}

fn project(
    row: &LedgerRow,
    audience: PresentationAudience,
    warn_omitted_request: impl FnOnce(),
) -> Option<ChatMessage> {
    use LedgerPermissionLifecycle::{Cancelled, Expired, Requested, Resolved};
    use LedgerRowData::*;
    let timestamp = &row.at;
    Some(match &row.data {
        UserInput { detail } => {
            let mut message = detail.message.clone();
            if let Some(id) = detail
                .client_message_id
                .as_ref()
                .filter(|id| !id.is_empty())
            {
                message
                    .metadata
                    .get_or_insert_default()
                    .stamp_client_message_id(id.clone());
            }
            ChatMessage::User(message)
        }
        ProviderRow { message } => {
            if is_reserved_script_evidence(message) {
                return None;
            }
            message.clone()
        }
        Notice { message, detail } => match detail {
            LedgerNoticeDetail::CliRow(detail) => ChatMessage::CliRow(CliRowMessage {
                timestamp: timestamp.clone(),
                content: message.clone(),
                presentation: {
                    is_cli_presentation(detail.presentation.as_value())?;
                    detail.presentation.clone()
                },
                format: detail.format,
                title: detail.title.clone(),
                disclosure: detail.disclosure,
            }),
            LedgerNoticeDetail::PreambleSelectionChanged(detail) => {
                ChatMessage::Notice(TranscriptNoticeMessage {
                    timestamp: timestamp.clone(),
                    content: message.clone(),
                    title: None,
                    detail: parse_transcript_notice_detail(&serde_json::json!({
                        "type": "preamble-selection-changed", "preambles": detail.preambles,
                    })),
                })
            }
            LedgerNoticeDetail::Other(detail) => {
                let detail = detail.as_value();
                match detail["type"].as_str() {
                    Some("script-request") => {
                        return project_script_request(row, detail, audience);
                    }
                    Some("script-outcome") => {
                        return project_script_outcome(row, message, detail, audience);
                    }
                    Some("script-update") => {
                        return project_script_update(row, detail);
                    }
                    _ => {}
                }
                if is_private_notice_detail(detail) {
                    return None;
                }
                let title = detail["title"].as_str();
                let (title, public) =
                    if matches!(detail["type"].as_str(), Some("agent-start-progress")) {
                        let mut fields = detail.clone();
                        if let Some(fields) = fields.as_object_mut() {
                            fields.shift_remove("title");
                            fields.shift_remove("nativeResultInput");
                        }
                        (title, parse_transcript_notice_detail(&fields))
                    } else {
                        (
                            title.filter(|text| !text.is_empty()),
                            project_ledger_agent_command_outcome(detail)
                                .map(TranscriptNoticeDetail::AgentCommandOutcome)
                                .or_else(|| {
                                    project_ledger_ticket_command_outcome(detail)
                                        .map(TranscriptNoticeDetail::TicketCommandOutcome)
                                })
                                .or_else(|| parse_transcript_notice_detail(detail)),
                        )
                    };
                ChatMessage::Notice(TranscriptNoticeMessage {
                    timestamp: timestamp.clone(),
                    content: message.clone(),
                    detail: public,
                    title: title.map(str::to_owned),
                })
            }
        },
        AgentSwitch { detail } => ChatMessage::AgentSwitch(AgentSwitchMessage {
            timestamp: timestamp.clone(),
            from_agent_id: detail.from_agent_id.clone(),
            to_agent_id: detail.to_agent_id.clone(),
            from_model: detail.from_model.clone(),
            to_model: detail.to_model.clone(),
            from_executor_id: detail.from_executor_id.clone(),
            to_executor_id: detail.to_executor_id.clone(),
        }),
        PermissionRequested { lifecycle } => {
            let Requested {
                permission_occurrence_id,
                requested_tool,
                reason,
                ..
            } = lifecycle
            else {
                return None;
            };
            let LedgerPermissionTool::ToolUse(tool) = requested_tool else {
                warn_omitted_request();
                return None;
            };
            let mut requested_tool = tool.as_ref().clone();
            if audience == PresentationAudience::Redacted
                && let ToolUseChatMessage::GarconScript { source, .. } = &mut requested_tool
            {
                *source = ScriptSource::Redacted;
            }
            ChatMessage::PermissionRequest(PermissionRequestMessage {
                timestamp: timestamp.clone(),
                permission_occurrence_id: permission_occurrence_id.clone(),
                requested_tool,
                reason: reason.clone(),
            })
        }
        PermissionResolved { lifecycle } => {
            let Resolved {
                permission_occurrence_id,
                decision,
            } = lifecycle
            else {
                return None;
            };
            let question_response = match &decision.response {
                Some(PermissionDecisionResponse::Provider(value)) => {
                    normalize_ask_user_question_decision_response(value.as_value())
                }
                Some(PermissionDecisionResponse::Structured(response)) => Some(response.clone()),
                None => None,
            };
            ChatMessage::PermissionResolved(PermissionResolvedMessage {
                timestamp: timestamp.clone(),
                permission_occurrence_id: permission_occurrence_id.clone(),
                allowed: decision.allow,
                question_response,
            })
        }
        PermissionCancelled {
            lifecycle:
                Cancelled {
                    permission_occurrence_id,
                    ..
                },
        } => ChatMessage::PermissionCancelled(PermissionCancelledMessage {
            timestamp: timestamp.clone(),
            permission_occurrence_id: permission_occurrence_id.clone(),
            reason: Some(Value::String("cancelled".into()).into()),
        }),
        PermissionExpired {
            lifecycle: Expired {
                permission_occurrence_id,
            },
        } => ChatMessage::PermissionExpired(PermissionExpiredMessage {
            timestamp: timestamp.clone(),
            permission_occurrence_id: permission_occurrence_id.clone(),
        }),
        Session { .. }
        | RunEnded { .. }
        | PermissionCancelled { .. }
        | PermissionExpired { .. } => return None,
    })
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use garcon_base::log::{LogLevel, LogMethod, Sink};

    use super::*;
    use crate::codec::{StoredLedgerRow, decode_ledger_row};

    #[derive(Default)]
    struct Warnings(RefCell<Vec<String>>);

    impl Sink for Warnings {
        fn write(&self, method: LogMethod, line: &str) {
            assert_eq!(method, LogMethod::Warn);
            self.0.borrow_mut().push(line.into());
        }
    }

    #[test]
    fn an_omitted_permission_request_warns_once_with_only_the_chat_and_row_address() {
        let row = decode_ledger_row(&StoredLedgerRow {
            view_id: "synthetic-view".into(), ordinal: Number(5.0),
            kind: "permission-requested".into(), at: "2026-11-28T09:00:00.000Z".into(),
            client_message_id: None,
            payload_json: r#"{"providerMeta":null,"value":{"kind":"requested","incarnation":"private-permission-id","requestedTool":{"type":"tool-result","timestamp":"ts","toolId":"private-tool-id","content":"private tool result"},"options":[],"reason":"private reason"}}"#.into(),
        }).unwrap();
        let warnings = Warnings::default();
        let logger = ScopedLogger::with_sink("ledger:presentation", LogLevel::Info, &warnings);
        assert!(
            ledger_row_to_message_with_logger(
                "ledger",
                &row,
                PresentationAudience::Redacted,
                &logger
            )
            .is_none()
        );
        assert_eq!(
            *warnings.0.borrow(),
            [
                "[ledger:presentation] Omitting stored permission request with a non-tool-use requested tool; chat \"ledger\", view \"synthetic-view\", ordinal 5"
            ]
        );
    }

    #[test]
    fn script_facts_project_with_audience_redaction() {
        use crate::contracts::{LedgerRowData, transcript_view_id};
        let view = "41a9eae5-d032-4acd-97d9-411408afc8ae";
        let invocation = "11111111-1111-4111-8111-111111111111";
        let row = |ordinal: u64, detail: Value| LedgerRow {
            view_id: transcript_view_id(view).unwrap(),
            ordinal,
            at: "2026-11-28T09:00:00.000Z".into(),
            provider_meta: None,
            data: LedgerRowData::Notice {
                message: "Script".into(),
                detail: LedgerNoticeDetail::Other(detail.into()),
            },
        };
        let request = row(
            2,
            serde_json::json!({
                "type": "script-request",
                "invocationId": invocation,
                "source": {"code": "return 7"},
                "kind": "ordinary",
            }),
        );
        let redacted =
            serde_json::to_value(ledger_row_to_message("ledger", &request).unwrap()).unwrap();
        assert_eq!(redacted["type"], "garcon-script-tool-use");
        assert_eq!(redacted["toolId"], format!("garcon-script:{invocation}"));
        assert_eq!(
            redacted["source"],
            serde_json::json!({"unavailable":"redacted"})
        );
        let interactive = serde_json::to_value(
            ledger_row_to_message_for("ledger", &request, PresentationAudience::InteractiveBrowser)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            interactive["source"],
            serde_json::json!({"code":"return 7"})
        );
        assert_eq!(interactive["kind"], "ordinary");

        let legacy = row(3, serde_json::json!({"type":"script-request"}));
        let legacy_json =
            serde_json::to_value(ledger_row_to_message("ledger", &legacy).unwrap()).unwrap();
        assert_eq!(
            legacy_json["toolId"],
            format!("garcon-script:legacy:{view}:3")
        );
        assert_eq!(
            legacy_json["source"],
            serde_json::json!({"unavailable":"redacted"})
        );
        let legacy_interactive = serde_json::to_value(
            ledger_row_to_message_for("ledger", &legacy, PresentationAudience::InteractiveBrowser)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            legacy_interactive["source"],
            serde_json::json!({"unavailable":"unavailable"})
        );

        let malformed = row(
            4,
            serde_json::json!({"type":"script-request","source":{"code":"x"}}),
        );
        assert!(ledger_row_to_message("ledger", &malformed).is_none());

        let outcome = ScriptOutcomeStored {
            invocation_id: Some(invocation.into()),
            request_view_id: view.into(),
            request_ordinal: 2,
            status: garcon_contract::script_result::ScriptResultStatus::Error,
            return_kind: garcon_contract::script_result::ScriptReturnKind::Value,
            effect_count: 0,
            code: Some("SYNTAX".into()),
            line: Some(3),
            denial_cause: Some(garcon_contract::script_permissions::DenialCause::ExecutorLimit),
            executor_id: Some("remote-1".into()),
            native_result_input: false,
        };
        let outcome_row = row(5, outcome.to_detail_value());
        let outcome_redacted =
            serde_json::to_value(ledger_row_to_message("ledger", &outcome_row).unwrap()).unwrap();
        assert_eq!(outcome_redacted["type"], "tool-result");
        assert_eq!(
            outcome_redacted["toolId"],
            format!("garcon-script:{invocation}")
        );
        assert_eq!(outcome_redacted["isError"], true);
        assert_eq!(outcome_redacted["content"]["type"], "garcon-script-result");
        assert_eq!(outcome_redacted["content"]["denialCause"], "executor-limit");
        assert!(outcome_redacted["content"].get("executorId").is_none());
        let outcome_interactive = serde_json::to_value(
            ledger_row_to_message_for(
                "ledger",
                &outcome_row,
                PresentationAudience::InteractiveBrowser,
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(outcome_interactive["content"]["executorId"], "remote-1");

        let update = ScriptUpdateStored {
            invocation_id: Some(invocation.into()),
            request_view_id: view.into(),
            request_ordinal: 2,
            update_id: "child:0".into(),
            kind: garcon_contract::script_result::ScriptUpdateKind::Child,
            status: garcon_contract::script_result::ScriptResultStatus::Unknown,
            count: 1,
            code: Some("CHILD_RESULT_UNAVAILABLE".into()),
            native_result_input: false,
        };
        let update_row = row(6, update.to_detail_value());
        let projected =
            serde_json::to_value(ledger_row_to_message("ledger", &update_row).unwrap()).unwrap();
        assert_eq!(projected["type"], "garcon-script-update");
        assert_eq!(projected["toolId"], format!("garcon-script:{invocation}"));
        assert_eq!(projected["kind"], "child");
        assert_eq!(projected["count"], 1);
        assert!(projected.get("source").is_none());

        let native_outcome = ScriptOutcomeStored {
            invocation_id: None,
            request_view_id: view.into(),
            request_ordinal: 2,
            status: garcon_contract::script_result::ScriptResultStatus::Ok,
            return_kind: garcon_contract::script_result::ScriptReturnKind::Value,
            effect_count: 0,
            code: None,
            line: None,
            denial_cause: None,
            executor_id: None,
            native_result_input: true,
        };
        assert!(
            ledger_row_to_message("ledger", &row(7, native_outcome.to_detail_value())).is_none()
        );
    }

    #[test]
    fn redacted_presentation_scrubs_nested_script_permission_requests() {
        use crate::contracts::{
            LedgerPermissionLifecycle, LedgerPermissionTool, LedgerRowData, transcript_view_id,
        };
        let row = LedgerRow {
            view_id: transcript_view_id("41a9eae5-d032-4acd-97d9-411408afc8ae").unwrap(),
            ordinal: 3,
            at: "2026-11-28T09:00:00.000Z".into(),
            provider_meta: None,
            data: LedgerRowData::PermissionRequested {
                lifecycle: LedgerPermissionLifecycle::Requested {
                    permission_occurrence_id: "occurrence".into(),
                    requested_tool: LedgerPermissionTool::ToolUse(Box::new(
                        ToolUseChatMessage::GarconScript {
                            timestamp: "2026-11-28T09:00:00.000Z".into(),
                            tool_id: "garcon-script:11111111-1111-4111-8111-111111111111".into(),
                            source: ScriptSource::Code("return synthetic_secret".into()),
                            kind: ScriptKind::Ordinary,
                        },
                    )),
                    options: vec![],
                    reason: None,
                },
            },
        };
        let redacted =
            serde_json::to_value(ledger_row_to_message("ledger", &row).unwrap()).unwrap();
        assert_eq!(redacted["type"], "permission-request");
        assert_eq!(
            redacted["requestedTool"]["source"],
            serde_json::json!({"unavailable":"redacted"})
        );
        let interactive = serde_json::to_value(
            ledger_row_to_message_for("ledger", &row, PresentationAudience::InteractiveBrowser)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            interactive["requestedTool"]["source"],
            serde_json::json!({"code":"return synthetic_secret"})
        );
    }

    fn notice_row(view: &str, ordinal: u64, message: &str, detail: Value) -> LedgerRow {
        use crate::contracts::{LedgerRowData, transcript_view_id};
        LedgerRow {
            view_id: transcript_view_id(view).unwrap(),
            ordinal,
            at: "2026-11-28T09:00:00.000Z".into(),
            provider_meta: None,
            data: LedgerRowData::Notice {
                message: message.into(),
                detail: LedgerNoticeDetail::Other(detail.into()),
            },
        }
    }

    fn projected_update(row: &LedgerRow) -> Value {
        let message = ledger_row_to_message("ledger", row).unwrap();
        assert!(matches!(&message, ChatMessage::GarconScriptUpdate(_)));
        serde_json::to_value(message).unwrap()
    }

    fn watch_control(view: &str, ordinal: u64, members: &[(&str, Option<&str>)]) -> String {
        use garcon_contract::script::{ScriptObject, ScriptReturn, ScriptValue};
        use garcon_contract::script_result::{ScriptPersistStatus, ScriptResultEnvelope};
        let turns = members
            .iter()
            .enumerate()
            .map(|(index, (status, archive_status))| {
                let mut fields = ScriptObject::from([
                    (
                        "chat_id".into(),
                        ScriptValue::String("1796000000000001".into()),
                    ),
                    (
                        "turn_id".into(),
                        ScriptValue::String(format!("synthetic-turn-{index}")),
                    ),
                    ("status".into(), ScriptValue::String((*status).into())),
                    ("best_effort".into(), ScriptValue::Bool(false)),
                    (
                        "text".into(),
                        ScriptValue::String("synthetic-private-watch-return".into()),
                    ),
                ]);
                if let Some(archive_status) = archive_status {
                    fields.insert(
                        "archive_status".into(),
                        ScriptValue::String((*archive_status).into()),
                    );
                }
                ScriptValue::Object(fields)
            })
            .collect();
        let object = ScriptObject::from([
            (
                "watch_id".into(),
                ScriptValue::String("33333333-3333-4333-8333-333333333333".into()),
            ),
            ("turns".into(), ScriptValue::Array(turns)),
        ]);
        ScriptResultEnvelope::success(
            view.into(),
            ordinal,
            ScriptReturn::Value(ScriptValue::Object(object)),
            ScriptPersistStatus::Unchanged,
        )
        .to_control_input()
        .unwrap()
    }

    #[test]
    fn historical_local_secondary_notices_project_safe_row_keyed_updates() {
        let view = "41a9eae5-d032-4acd-97d9-411408afc8ae";
        for (message, status, code) in [
            ("Script child completed.", "ok", None),
            ("Script child failed.", "error", Some("CHILD_SYNTHETIC")),
            (
                "Script child was interrupted.",
                "error",
                Some("CHILD_INTERRUPTED"),
            ),
            (
                "Script child outcome is unavailable.",
                "unknown",
                Some("CHILD_RESULT_UNAVAILABLE"),
            ),
        ] {
            let mut detail = serde_json::json!({
                "type": "script-outcome",
                "requestViewId": view,
                "requestOrdinal": 2,
                "status": status,
                "effectCount": 1,
                "title": "Garcon Script child",
            });
            if let Some(code) = code {
                detail["code"] = serde_json::json!(code);
            }
            let row = notice_row(view, 8, message, detail);
            let projected = projected_update(&row);
            assert_eq!(projected["type"], "garcon-script-update");
            assert_eq!(projected["kind"], "child");
            assert_eq!(projected["status"], status);
            assert_eq!(projected["count"], 1);
            assert_eq!(
                projected["toolId"],
                format!("garcon-script:legacy:{view}:2")
            );
            assert_eq!(projected["updateId"], format!("legacy-child:{view}:8"));
            assert_eq!(projected["requestViewId"], view);
            assert_eq!(projected["requestOrdinal"], 2);
            assert_eq!(projected.get("code").and_then(Value::as_str), code);
            assert!(projected.get("source").is_none());
            assert!(projected.get("message").is_none());
            assert_eq!(projected_update(&row)["updateId"], projected["updateId"]);
        }

        let secret = "synthetic-private-watch-return";
        let control = watch_control(
            view,
            2,
            &[("completed", Some("archived")), ("completed", None)],
        );
        let row = notice_row(
            view,
            9,
            &control,
            serde_json::json!({
                "type": "script-outcome",
                "requestViewId": view,
                "requestOrdinal": 2,
                "status": "ok",
                "effectCount": 0,
                "title": "Garcon Script watch",
            }),
        );
        let projected = projected_update(&row);
        assert_eq!(projected["kind"], "watch");
        assert_eq!(projected["status"], "ok");
        assert_eq!(projected["count"], 2);
        assert_eq!(
            projected["toolId"],
            format!("garcon-script:legacy:{view}:2")
        );
        assert_eq!(projected["updateId"], format!("legacy-watch:{view}:9"));
        assert!(projected.get("code").is_none());
        assert!(projected.get("source").is_none());
        let rendered = projected.to_string();
        assert!(!rendered.contains(secret));
        assert!(!rendered.contains("garcon-script-result"));
        assert!(!rendered.contains("watch_id"));
    }

    #[test]
    fn historical_watch_derives_status_and_count_from_members() {
        let view = "41a9eae5-d032-4acd-97d9-411408afc8ae";
        let watch_detail = || {
            serde_json::json!({
                "type": "script-outcome",
                "requestViewId": view,
                "requestOrdinal": 2,
                "status": "ok",
                "effectCount": 0,
                "title": "Garcon Script watch",
            })
        };
        for (members, status, code) in [
            (
                vec![("completed", None), ("failed", None)],
                "error",
                Some("WATCH_MEMBER_FAILED"),
            ),
            (
                vec![("completed", None), ("interrupted", None)],
                "error",
                Some("WATCH_MEMBER_FAILED"),
            ),
            (
                vec![("failed", None), ("running", None)],
                "unknown",
                Some("WATCH_RESULT_UNKNOWN"),
            ),
            (
                vec![("completed", Some("unconfirmed"))],
                "unknown",
                Some("WATCH_RESULT_UNKNOWN"),
            ),
        ] {
            let count = members.len();
            let control = watch_control(view, 2, &members);
            let row = notice_row(view, 9, &control, watch_detail());
            let projected = projected_update(&row);
            assert_eq!(projected["kind"], "watch");
            assert_eq!(projected["status"], status);
            assert_eq!(projected["count"], count);
            assert_eq!(projected.get("code").and_then(Value::as_str), code);
        }

        let mismatched = watch_control(view, 3, &[("completed", None)]);
        assert!(
            ledger_row_to_message("ledger", &notice_row(view, 9, &mismatched, watch_detail()))
                .is_none()
        );
        for control in [
            watch_control(view, 2, &[]),
            {
                use garcon_contract::script::{ScriptObject, ScriptReturn, ScriptValue};
                use garcon_contract::script_result::{ScriptPersistStatus, ScriptResultEnvelope};
                let no_turns = ScriptObject::from([(
                    "watch_id".into(),
                    ScriptValue::String("33333333-3333-4333-8333-333333333333".into()),
                )]);
                ScriptResultEnvelope::success(
                    view.into(),
                    2,
                    ScriptReturn::Value(ScriptValue::Object(no_turns)),
                    ScriptPersistStatus::Unchanged,
                )
                .to_control_input()
                .unwrap()
            },
            {
                use garcon_contract::script::{ScriptObject, ScriptReturn, ScriptValue};
                use garcon_contract::script_result::{ScriptPersistStatus, ScriptResultEnvelope};
                let mut turns = watch_control_member_object();
                turns.remove("best_effort");
                let object = ScriptObject::from([
                    (
                        "watch_id".into(),
                        ScriptValue::String("33333333-3333-4333-8333-333333333333".into()),
                    ),
                    (
                        "turns".into(),
                        ScriptValue::Array(vec![ScriptValue::Object(turns)]),
                    ),
                ]);
                ScriptResultEnvelope::success(
                    view.into(),
                    2,
                    ScriptReturn::Value(ScriptValue::Object(object)),
                    ScriptPersistStatus::Unchanged,
                )
                .to_control_input()
                .unwrap()
            },
        ] {
            assert!(
                ledger_row_to_message("ledger", &notice_row(view, 9, &control, watch_detail()))
                    .is_none()
            );
        }
    }

    fn watch_control_member_object() -> garcon_contract::script::ScriptObject {
        use garcon_contract::script::{ScriptObject, ScriptValue};
        ScriptObject::from([
            (
                "chat_id".into(),
                ScriptValue::String("1796000000000001".into()),
            ),
            (
                "turn_id".into(),
                ScriptValue::String("synthetic-turn-0".into()),
            ),
            ("status".into(), ScriptValue::String("completed".into())),
            ("best_effort".into(), ScriptValue::Bool(false)),
        ])
    }

    #[test]
    fn historical_imported_child_failures_are_standalone_and_success_is_suppressed() {
        let view = "41a9eae5-d032-4acd-97d9-411408afc8ae";
        for (message, status, code) in [
            ("Script child failed.", "error", "CHILD_SYNTHETIC"),
            (
                "Script child was interrupted.",
                "error",
                "CHILD_INTERRUPTED",
            ),
            (
                "Script child outcome is unavailable.",
                "unknown",
                "CHILD_RESULT_UNAVAILABLE",
            ),
        ] {
            let row = notice_row(
                view,
                7,
                message,
                serde_json::json!({
                    "type": "script-outcome",
                    "requestViewId": view,
                    "requestOrdinal": 2,
                    "status": status,
                    "effectCount": 1,
                    "code": code,
                    "title": "Script",
                    "nativeResultInput": true,
                }),
            );
            let projected = projected_update(&row);
            assert_eq!(projected["kind"], "child");
            assert_eq!(projected["status"], status);
            assert_eq!(projected["code"], code);
            assert_eq!(projected["count"], 1);
            assert_eq!(
                projected["toolId"],
                format!("garcon-script:legacy:{view}:7")
            );
            assert_ne!(
                projected["toolId"],
                format!("garcon-script:legacy:{view}:2")
            );
            assert_eq!(projected["updateId"], format!("legacy-child:{view}:7"));
            assert_eq!(projected["requestViewId"], view);
            assert_eq!(projected["requestOrdinal"], 2);
        }

        let success = notice_row(
            view,
            7,
            "Script child completed.",
            serde_json::json!({
                "type": "script-outcome",
                "requestViewId": view,
                "requestOrdinal": 2,
                "status": "ok",
                "effectCount": 1,
                "title": "Script",
                "nativeResultInput": true,
            }),
        );
        assert!(ledger_row_to_message("ledger", &success).is_none());

        for (status, effect_count, code) in [
            ("ok", 0, None),
            ("error", 2, Some("SYNTHETIC")),
            ("unknown", 1, Some("SYNTHETIC")),
        ] {
            let mut detail = serde_json::json!({
                "type": "script-outcome",
                "requestViewId": view,
                "requestOrdinal": 2,
                "status": status,
                "effectCount": effect_count,
                "title": "Script",
                "nativeResultInput": true,
            });
            if let Some(code) = code {
                detail["code"] = serde_json::json!(code);
            }
            let echo = notice_row(view, 7, "Script failed.", detail);
            assert!(ledger_row_to_message("ledger", &echo).is_none());
        }
    }

    #[test]
    fn imported_child_update_echoes_suppress_success_and_standalone_failures() {
        let view = "41a9eae5-d032-4acd-97d9-411408afc8ae";
        let update =
            |ordinal, detail: Value| notice_row(view, ordinal, "Script update recorded.", detail);
        let success = update(
            7,
            serde_json::json!({
                "type": "script-update",
                "requestViewId": view,
                "requestOrdinal": 2,
                "updateId": "child:1",
                "kind": "child",
                "status": "ok",
                "count": 1,
                "nativeResultInput": true,
            }),
        );
        assert!(ledger_row_to_message("ledger", &success).is_none());
        for (status, code) in [
            ("error", "CHILD_SYNTHETIC"),
            ("error", "CHILD_INTERRUPTED"),
            ("unknown", "CHILD_RESULT_UNAVAILABLE"),
        ] {
            let row = update(
                7,
                serde_json::json!({
                    "type": "script-update",
                    "requestViewId": view,
                    "requestOrdinal": 2,
                    "updateId": "child:1",
                    "kind": "child",
                    "status": status,
                    "count": 1,
                    "code": code,
                    "nativeResultInput": true,
                }),
            );
            let projected = projected_update(&row);
            assert_eq!(projected["kind"], "child");
            assert_eq!(projected["status"], status);
            assert_eq!(projected["code"], code);
            assert_eq!(projected["count"], 1);
            assert_eq!(
                projected["toolId"],
                format!("garcon-script:legacy:{view}:7")
            );
            assert_eq!(projected["updateId"], format!("legacy-child:{view}:7"));
            assert_eq!(projected["requestViewId"], view);
            assert_eq!(projected["requestOrdinal"], 2);
        }
        for detail in [
            serde_json::json!({
                "type": "script-update",
                "requestViewId": view,
                "requestOrdinal": 2,
                "updateId": "child:1",
                "kind": "watch",
                "status": "error",
                "count": 1,
                "code": "CHILD_SYNTHETIC",
                "nativeResultInput": true,
            }),
            serde_json::json!({
                "type": "script-update",
                "invocationId": "11111111-1111-4111-8111-111111111111",
                "requestViewId": view,
                "requestOrdinal": 2,
                "updateId": "child:1",
                "kind": "child",
                "status": "error",
                "count": 1,
                "code": "CHILD_SYNTHETIC",
                "nativeResultInput": true,
            }),
            serde_json::json!({
                "type": "script-update",
                "requestViewId": view,
                "requestOrdinal": 2,
                "updateId": "child:99",
                "kind": "child",
                "status": "error",
                "count": 1,
                "code": "CHILD_SYNTHETIC",
                "nativeResultInput": true,
            }),
            serde_json::json!({
                "type": "script-update",
                "requestViewId": view,
                "requestOrdinal": 2,
                "updateId": "child:01",
                "kind": "child",
                "status": "error",
                "count": 1,
                "code": "CHILD_SYNTHETIC",
                "nativeResultInput": true,
            }),
            serde_json::json!({
                "type": "script-update",
                "requestViewId": view,
                "requestOrdinal": 2,
                "updateId": "child:1",
                "kind": "child",
                "status": "error",
                "count": 2,
                "code": "CHILD_SYNTHETIC",
                "nativeResultInput": true,
            }),
            serde_json::json!({
                "type": "script-update",
                "requestViewId": view,
                "requestOrdinal": 2,
                "updateId": "child:1",
                "kind": "child",
                "status": "error",
                "count": 1,
                "nativeResultInput": true,
            }),
            serde_json::json!({
                "type": "script-update",
                "requestViewId": view,
                "requestOrdinal": 2,
                "updateId": "child:1",
                "kind": "child",
                "status": "error",
                "count": 1,
                "code": "CHILD_SYNTHETIC",
                "nativeResultInput": false,
            }),
        ] {
            let row = update(7, detail);
            assert!(ledger_row_to_message("ledger", &row).is_none());
        }
    }

    #[test]
    fn safe_row_keyed_watch_updates_project_only_at_their_row() {
        let view = "41a9eae5-d032-4acd-97d9-411408afc8ae";
        let facts = |status, count, code| WatchUpdateFacts {
            status,
            count,
            code,
        };
        for (status, count, code) in [
            (ScriptResultStatus::Ok, 2, None),
            (
                ScriptResultStatus::Error,
                2,
                Some("WATCH_MEMBER_FAILED".to_owned()),
            ),
            (
                ScriptResultStatus::Unknown,
                1,
                Some("WATCH_RESULT_UNKNOWN".to_owned()),
            ),
        ] {
            let detail =
                safe_watch_update_detail(view, 2, view, 9, &facts(status, count, code.clone()));
            let row = notice_row(view, 9, SCRIPT_UPDATE_SUMMARY, detail);
            let projected = projected_update(&row);
            assert_eq!(projected["kind"], "watch");
            assert_eq!(projected["status"], serde_json::to_value(status).unwrap());
            assert_eq!(projected["count"], count);
            assert_eq!(
                projected.get("code").and_then(Value::as_str),
                code.as_deref()
            );
            assert_eq!(
                projected["toolId"],
                format!("garcon-script:legacy:{view}:2")
            );
            assert_eq!(projected["updateId"], format!("legacy-watch:{view}:9"));
        }

        for detail in [
            safe_watch_update_detail(view, 2, view, 8, &facts(ScriptResultStatus::Ok, 1, None)),
            safe_watch_update_detail(view, 2, view, 9, &facts(ScriptResultStatus::Ok, 0, None)),
            safe_watch_update_detail(
                view,
                2,
                view,
                9,
                &facts(
                    ScriptResultStatus::Error,
                    1,
                    Some("WATCH_RESULT_UNKNOWN".to_owned()),
                ),
            ),
            {
                let mut detail = safe_watch_update_detail(
                    view,
                    2,
                    view,
                    9,
                    &facts(ScriptResultStatus::Ok, 1, None),
                );
                detail["nativeResultInput"] = serde_json::json!(true);
                detail
            },
        ] {
            let row = notice_row(view, 9, SCRIPT_UPDATE_SUMMARY, detail);
            assert!(ledger_row_to_message("ledger", &row).is_none());
        }
    }

    #[test]
    fn malicious_or_ambiguous_script_outcomes_never_project_primary_or_leak_contents() {
        let view = "41a9eae5-d032-4acd-97d9-411408afc8ae";
        let watch_detail = |status: &str, effect_count: u64| {
            serde_json::json!({
                "type": "script-outcome",
                "requestViewId": view,
                "requestOrdinal": 2,
                "status": status,
                "effectCount": effect_count,
                "title": "Garcon Script watch",
            })
        };
        let raw_object = serde_json::json!({
            "type": "script-outcome",
            "requestViewId": view,
            "requestOrdinal": 2,
            "status": "ok",
            "effectCount": 0,
            "title": "Garcon Script watch",
        });
        for (message, detail) in [
            (
                "{\"watch_id\":\"synthetic\",\"turns\":[{\"text\":\"synthetic-secret\"}]}",
                raw_object.clone(),
            ),
            (
                "<garcon-script-result>\nnot-json\n</garcon-script-result>",
                raw_object.clone(),
            ),
            ("Script completed.", watch_detail("error", 0)),
            ("Script completed.", watch_detail("ok", 1)),
        ] {
            assert!(
                ledger_row_to_message("ledger", &notice_row(view, 7, message, detail)).is_none()
            );
        }
        let mut mismatched = watch_detail("ok", 0);
        mismatched["nativeResultInput"] = serde_json::json!(true);
        assert!(
            ledger_row_to_message(
                "ledger",
                &notice_row(view, 7, "Script completed.", mismatched)
            )
            .is_none()
        );
        for detail in [
            serde_json::json!({
                "type": "script-outcome",
                "requestViewId": view,
                "requestOrdinal": 2,
                "status": "error",
                "effectCount": 1,
                "code": "CHILD_SYNTHETIC",
                "title": "Garcon Script child",
                "nativeResultInput": true,
            }),
            serde_json::json!({
                "type": "script-outcome",
                "requestViewId": view,
                "requestOrdinal": 2,
                "status": "error",
                "effectCount": 1,
                "code": "CHILD_SYNTHETIC",
                "title": "Garcon Script child",
            }),
            serde_json::json!({
                "type": "script-outcome",
                "requestViewId": view,
                "requestOrdinal": 2,
                "status": "error",
                "effectCount": 1,
                "code": "CHILD_SYNTHETIC",
                "title": "Script",
            }),
            serde_json::json!({
                "type": "script-outcome",
                "requestViewId": view,
                "requestOrdinal": 2,
                "status": "error",
                "effectCount": 1,
                "code": "CHILD_SYNTHETIC",
            }),
        ] {
            let message = if detail["title"].as_str() == Some(HISTORICAL_CHILD_TITLE) {
                "Script child completed."
            } else {
                "Script child failed."
            };
            assert!(
                ledger_row_to_message("ledger", &notice_row(view, 7, message, detail)).is_none()
            );
        }

        let legacy = notice_row(
            view,
            7,
            "Script failed.",
            serde_json::json!({
                "type": "script-outcome",
                "requestViewId": view,
                "requestOrdinal": 2,
                "status": "error",
                "effectCount": 2,
                "code": "SYNTHETIC",
                "line": 3,
                "title": "Garcon Script",
            }),
        );
        let projected =
            serde_json::to_value(ledger_row_to_message("ledger", &legacy).unwrap()).unwrap();
        assert_eq!(projected["type"], "tool-result");
        assert_eq!(
            projected["toolId"],
            format!("garcon-script:legacy:{view}:2")
        );
        assert_eq!(projected["isError"], true);
        assert_eq!(projected["content"]["type"], "garcon-script-result");
        assert_eq!(projected["content"]["status"], "error");
        assert_eq!(projected["content"]["returnKind"], "historical");
        assert_eq!(projected["content"]["effectCount"], 2);
        assert_eq!(projected["content"]["code"], "SYNTHETIC");
        assert_eq!(projected["content"]["line"], 3);
        assert!(projected["content"].get("executorId").is_none());
    }

    #[test]
    fn provider_rows_with_script_evidence_are_never_cloned() {
        use crate::contracts::{LedgerRowData, transcript_view_id};
        let view = "41a9eae5-d032-4acd-97d9-411408afc8ae";
        let reserved_tool_id = format!("garcon-script:{view}");
        let messages = [
            serde_json::json!({
                "type": "garcon-script-tool-use",
                "timestamp": "t",
                "toolId": reserved_tool_id,
                "source": {"code": "return synthetic_secret"},
                "kind": "ordinary",
            }),
            serde_json::json!({
                "type": "bash-tool-use",
                "timestamp": "t",
                "toolId": reserved_tool_id,
                "command": "true",
            }),
            serde_json::json!({
                "type": "tool-result",
                "timestamp": "t",
                "toolId": reserved_tool_id,
                "content": "result",
                "isError": false,
            }),
            serde_json::json!({
                "type": "permission-request",
                "timestamp": "t",
                "permissionOccurrenceId": "occurrence",
                "requestedTool": {
                    "type": "garcon-script-tool-use",
                    "timestamp": "t",
                    "toolId": reserved_tool_id,
                    "source": {"code": "return synthetic_secret"},
                    "kind": "ordinary",
                },
            }),
            serde_json::json!({
                "type": "permission-request",
                "timestamp": "t",
                "permissionOccurrenceId": "occurrence",
                "requestedTool": {
                    "type": "bash-tool-use",
                    "timestamp": "t",
                    "toolId": reserved_tool_id,
                    "command": "true",
                },
            }),
            serde_json::json!({
                "type": "garcon-script-update",
                "timestamp": "t",
                "toolId": reserved_tool_id,
                "updateId": "child:0",
                "kind": "child",
                "status": "ok",
                "count": 1,
                "requestViewId": view,
                "requestOrdinal": 2,
            }),
        ];
        for raw in messages {
            let message = garcon_contract::chat_types::parse_chat_message(&raw)
                .unwrap()
                .unwrap();
            let row = LedgerRow {
                view_id: transcript_view_id(view).unwrap(),
                ordinal: 4,
                at: "2026-11-28T09:00:00.000Z".into(),
                provider_meta: None,
                data: LedgerRowData::ProviderRow { message },
            };
            assert!(ledger_row_to_message("ledger", &row).is_none());
            assert!(
                ledger_row_to_message_for("ledger", &row, PresentationAudience::InteractiveBrowser)
                    .is_none()
            );
        }
        let reserved_content = LedgerRow {
            view_id: transcript_view_id(view).unwrap(),
            ordinal: 4,
            at: "2026-11-28T09:00:00.000Z".into(),
            provider_meta: None,
            data: LedgerRowData::ProviderRow {
                message: ChatMessage::ToolResult(ToolResultMessage::new(
                    "t".into(),
                    "ordinary-tool".into(),
                    garcon_js::json::Opaque::from_value(serde_json::json!({
                        "type": "garcon-script-result",
                        "requestViewId": view,
                        "requestOrdinal": 2,
                        "status": "ok",
                        "returnKind": "silent",
                        "effectCount": 0,
                    })),
                    false,
                    None,
                )),
            },
        };
        assert!(ledger_row_to_message("ledger", &reserved_content).is_none());
        assert!(
            ledger_row_to_message_for(
                "ledger",
                &reserved_content,
                PresentationAudience::InteractiveBrowser
            )
            .is_none()
        );
        let ordinary = garcon_contract::chat_types::parse_chat_message(&serde_json::json!({
            "type": "bash-tool-use",
            "timestamp": "t",
            "toolId": "ordinary-tool",
            "command": "true",
        }))
        .unwrap()
        .unwrap();
        let row = LedgerRow {
            view_id: transcript_view_id(view).unwrap(),
            ordinal: 4,
            at: "2026-11-28T09:00:00.000Z".into(),
            provider_meta: None,
            data: LedgerRowData::ProviderRow { message: ordinary },
        };
        assert!(ledger_row_to_message("ledger", &row).is_some());
    }
}
