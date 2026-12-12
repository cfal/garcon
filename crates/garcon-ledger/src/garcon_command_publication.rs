use garcon_base::errors::NamedError;
use garcon_contract::{
    chat_id::ChatId,
    chat_types::ChatMessage,
    garcon_command_rejection::{GarconCommandIssue, garcon_command_rejection_notice},
    garcon_commands::{
        GarconCommandTransform, GarconEdgeCommand, INTER_AGENT_MESSAGE_NOTICE_TITLE,
        extract_garcon_commands,
    },
    garcon_workflow_signal::{
        GarconWorkflowSignal, WorkflowSignalExtraction, extract_trailing_workflow_signals,
    },
    script_frame::{ScriptFrameError, extract_script},
};
use garcon_interface::producer::AgentProducedRow;
use garcon_js::json::Opaque;
use serde::Serialize;
use serde_json::json;

use crate::{
    contracts::{LedgerRow, LedgerRowData, LedgerRowDraft, TranscriptViewId},
    garcon_command_request::{
        notice, request_notice, script_request_notice, workflow_signal_notice,
    },
    sqlite_operations::LedgerResult,
};

pub struct ProducerPublication {
    pub drafts: Vec<LedgerRowDraft>,
    pub commands: Vec<PendingGarconCommand>,
    pub rejections: Vec<PendingGarconCommandRejection>,
    pub workflow_signals: Vec<PendingWorkflowSignal>,
    pub workflow_signal_rejected: bool,
    pub(crate) emit_only: bool,
    scripts: Vec<PendingScript>,
}

struct PendingScript {
    index: usize,
    source: Result<String, ScriptFrameError>,
}

pub struct CommittedScript<'a> {
    pub request_ordinal: u64,
    pub at: &'a str,
    pub source: Result<&'a str, ScriptFrameError>,
}

pub struct CommittedLegacyCommand<'a> {
    pub request_ordinal: u64,
    pub at: &'a str,
    pub command: &'a GarconEdgeCommand,
}

impl ProducerPublication {
    pub(crate) fn committed_legacy_commands<'a>(
        &'a self,
        rows: &'a [LedgerRow],
    ) -> LedgerResult<Vec<CommittedLegacyCommand<'a>>> {
        self.commands
            .iter()
            .map(|item| {
                let row = committed_request_row(rows, item.request_draft_index)?;
                Ok(CommittedLegacyCommand {
                    request_ordinal: row.ordinal,
                    at: &row.at,
                    command: &item.command,
                })
            })
            .collect()
    }

    pub(crate) fn committed_scripts<'a>(
        &'a self,
        rows: &'a [LedgerRow],
    ) -> LedgerResult<Vec<CommittedScript<'a>>> {
        self.scripts
            .iter()
            .map(|item| {
                let row = rows
                    .get(item.index)
                    .filter(|row| matches!(row.data, LedgerRowData::Notice { .. }))
                    .ok_or_else(|| missing_evidence("Committed script notice is missing"))?;
                Ok(CommittedScript {
                    request_ordinal: row.ordinal,
                    at: &row.at,
                    source: item.source.as_deref().map_err(|error| *error),
                })
            })
            .collect()
    }
}

fn committed_request_row(rows: &[LedgerRow], index: usize) -> LedgerResult<&LedgerRow> {
    rows.get(index)
        .filter(|row| matches!(row.data, LedgerRowData::Notice { .. }))
        .ok_or_else(|| missing_evidence("Committed Garcon request row is missing").into())
}

#[derive(Debug)]
pub struct PendingWorkflowSignal {
    pub signal: GarconWorkflowSignal,
    pub notice_draft_index: usize,
}

pub struct CommittedWorkflowSignal<'a> {
    pub request_ordinal: u64,
    pub signal: &'a GarconWorkflowSignal,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingGarconCommand {
    pub command: GarconEdgeCommand,
    pub at: String,
    pub request_draft_index: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingGarconCommandRejection {
    pub issues: Vec<GarconCommandIssue>,
    pub notice_draft_index: usize,
}

pub fn canonicalize_garcon_producer_rows(
    rows: Vec<AgentProducedRow>,
) -> LedgerResult<ProducerPublication> {
    canonicalize(rows, false)
}

pub fn canonicalize_managed_producer_rows(
    rows: Vec<AgentProducedRow>,
) -> LedgerResult<ProducerPublication> {
    canonicalize(rows, true)
}

fn canonicalize(
    rows: Vec<AgentProducedRow>,
    accepts_workflow_signals: bool,
) -> LedgerResult<ProducerPublication> {
    let mut publication = ProducerPublication {
        drafts: Vec::with_capacity(rows.len()),
        commands: Vec::new(),
        rejections: Vec::new(),
        workflow_signals: Vec::new(),
        workflow_signal_rejected: false,
        emit_only: accepts_workflow_signals,
        scripts: Vec::new(),
    };
    for AgentProducedRow {
        message,
        provider_meta,
    } in rows
    {
        let at = message_timestamp(&message).to_owned();
        if let ChatMessage::Assistant(assistant) = &message
            && let Some(frame) = extract_script(assistant)
        {
            publication.workflow_signal_rejected |=
                accepts_workflow_signals && matches!(frame.source, Err(ScriptFrameError::Mixed));
            if let Some(remaining) = frame.remaining_message(assistant) {
                publication.drafts.push(LedgerRowDraft {
                    at: at.clone(),
                    data: LedgerRowData::ProviderRow {
                        message: ChatMessage::Assistant(remaining),
                    },
                    provider_meta,
                });
            }
            publication.scripts.push(PendingScript {
                index: publication.drafts.len(),
                source: frame.source.map(str::to_owned),
            });
            publication.drafts.push(script_request_notice(&at));
            continue;
        }
        let extraction = match &message {
            ChatMessage::Assistant(assistant) if accepts_workflow_signals => {
                extract_trailing_workflow_signals(assistant)
            }
            _ => None,
        };
        let (message, signals) = match extraction {
            Some(WorkflowSignalExtraction::Signals { message, signals }) => {
                (message.map(ChatMessage::Assistant), signals)
            }
            Some(WorkflowSignalExtraction::Malformed) => {
                publication.workflow_signal_rejected = true;
                (Some(message), Vec::new())
            }
            None => (Some(message), Vec::new()),
        };
        if let Some(message) = message {
            canonicalize_message(&mut publication, message, provider_meta)?;
        }
        for signal in signals {
            let notice = workflow_signal_notice(&at, &signal);
            publication.workflow_signals.push(PendingWorkflowSignal {
                signal,
                notice_draft_index: publication.drafts.len(),
            });
            publication.drafts.push(notice);
        }
    }
    Ok(publication)
}

fn canonicalize_message(
    publication: &mut ProducerPublication,
    message: ChatMessage,
    provider_meta: Option<Opaque>,
) -> LedgerResult<()> {
    let Some(GarconCommandTransform {
        message: remaining,
        commands,
        issues,
    }) = extract_garcon_commands(&message)
    else {
        publication.drafts.push(LedgerRowDraft {
            at: message_timestamp(&message).into(),
            data: LedgerRowData::ProviderRow { message },
            provider_meta,
        });
        return Ok(());
    };
    let at = message_timestamp(&message);
    if let Some(remaining) = remaining {
        publication.drafts.push(LedgerRowDraft {
            at: remaining.timestamp.clone(),
            data: LedgerRowData::ProviderRow {
                message: ChatMessage::Assistant(remaining),
            },
            provider_meta,
        });
    }
    for command in commands {
        let draft = request_notice(at, &command)?;
        publication.commands.push(PendingGarconCommand {
            command,
            at: at.into(),
            request_draft_index: publication.drafts.len(),
        });
        publication.drafts.push(draft);
    }
    if issues.is_empty() {
        return Ok(());
    }
    let notice_draft_index = publication.drafts.len();
    publication.drafts.extend(issues.iter().map(|issue| {
        let command = issue.command.as_str();
        notice(at, garcon_command_rejection_notice(command), json!({
            "title": if command == "send-message" { INTER_AGENT_MESSAGE_NOTICE_TITLE } else { "Agent command" },
        }))
    }));
    publication.rejections.push(PendingGarconCommandRejection {
        issues,
        notice_draft_index,
    });
    Ok(())
}

pub fn committed_workflow_signals<'a>(
    publication: &'a ProducerPublication,
    committed_rows: &[LedgerRow],
) -> LedgerResult<Vec<CommittedWorkflowSignal<'a>>> {
    publication
        .workflow_signals
        .iter()
        .map(|pending| {
            let row = committed_rows
                .get(pending.notice_draft_index)
                .ok_or_else(|| missing_evidence("Committed workflow signal row is missing"))?;
            Ok(CommittedWorkflowSignal {
                request_ordinal: row.ordinal,
                signal: &pending.signal,
            })
        })
        .collect()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCommandSource<'a> {
    pub chat_id: &'a str,
    pub view_id: &'a TranscriptViewId,
    pub request_ordinal: u64,
    pub run_id: Option<&'a str>,
    pub at: &'a str,
}

pub enum GarconCommandDispatch<'a> {
    Request {
        source: AgentCommandSource<'a>,
        command: &'a GarconEdgeCommand,
    },
    ChatIdRequest {
        chat_id: &'a str,
        view_id: &'a TranscriptViewId,
        run_id: Option<&'a str>,
        at: &'a str,
        request_ordinal: u64,
    },
    InterAgentMessage {
        source_chat_id: &'a str,
        source_view_id: &'a TranscriptViewId,
        run_id: Option<&'a str>,
        request_ordinal: u64,
        request_at: &'a str,
        recipients: &'a [ChatId],
        hide_sender: bool,
        body: &'a str,
    },
    Rejected {
        chat_id: &'a str,
        view_id: &'a TranscriptViewId,
        notice_ordinal: u64,
        issues: &'a [GarconCommandIssue],
    },
}

pub fn dispatch_garcon_commands<'a>(
    publication: &'a ProducerPublication,
    chat_id: &'a str,
    view_id: &'a TranscriptViewId,
    run_id: Option<&'a str>,
    committed_rows: &'a [LedgerRow],
    mut dispatch: impl FnMut(GarconCommandDispatch<'a>) -> LedgerResult<()>,
) -> LedgerResult<()> {
    use GarconEdgeCommand::*;
    for PendingGarconCommand {
        command,
        at,
        request_draft_index,
    } in &publication.commands
    {
        let row = committed_request_row(committed_rows, *request_draft_index)?;
        let request = match command {
            GetChatId => GarconCommandDispatch::ChatIdRequest {
                chat_id,
                view_id,
                run_id,
                at,
                request_ordinal: row.ordinal,
            },
            SendMessage {
                recipients,
                hide_sender,
                body,
            } => GarconCommandDispatch::InterAgentMessage {
                source_chat_id: chat_id,
                source_view_id: view_id,
                run_id,
                request_ordinal: row.ordinal,
                request_at: at,
                recipients,
                hide_sender: *hide_sender,
                body,
            },
            StartAgent(_) | ResumeAgent(_) | StopAgent(_) | Schedule(_) | Ticket(_) => {
                GarconCommandDispatch::Request {
                    source: AgentCommandSource {
                        chat_id,
                        view_id,
                        run_id,
                        at,
                        request_ordinal: row.ordinal,
                    },
                    command,
                }
            }
        };
        dispatch(request)?;
    }
    for rejection in &publication.rejections {
        let row = committed_rows
            .get(rejection.notice_draft_index)
            .filter(|row| matches!(row.data, LedgerRowData::Notice { .. }))
            .ok_or_else(|| missing_evidence("Committed Garcon rejection notice is missing"))?;
        dispatch(GarconCommandDispatch::Rejected {
            chat_id,
            view_id,
            notice_ordinal: row.ordinal,
            issues: &rejection.issues,
        })?;
    }
    Ok(())
}

fn missing_evidence(message: &str) -> NamedError {
    NamedError {
        name: "Error".into(),
        message: message.into(),
        code: None,
    }
}

pub(crate) fn message_timestamp(message: &ChatMessage) -> &str {
    use ChatMessage::*;
    match message {
        User(value) => &value.timestamp,
        Assistant(value) => &value.timestamp,
        CommandOutput(value) => &value.timestamp,
        CommandResult(value) => &value.timestamp,
        Thinking(value) => &value.timestamp,
        ToolUse(value) => value.timestamp(),
        ToolResult(value) => &value.timestamp,
        Error(value) => &value.timestamp,
        Notice(value) => &value.timestamp,
        CliRow(value) => &value.timestamp,
        PermissionRequest(value) => &value.timestamp,
        PermissionResolved(value) => &value.timestamp,
        PermissionCancelled(value) => &value.timestamp,
        PermissionExpired(value) => &value.timestamp,
        Compaction(value) => &value.timestamp,
        AgentSwitch(value) => &value.timestamp,
    }
}
