use garcon_base::errors::NamedError;
use garcon_contract::{
    chat_types::ChatMessage, garcon_commands::GarconEdgeCommand, script_frame::ScriptFrameError,
};
use garcon_interface::producer::AgentProducedRow;
use garcon_js::json::Opaque;
use serde::Serialize;

use crate::{
    contracts::{LedgerRow, LedgerRowData, LedgerRowDraft, TranscriptViewId},
    garcon_command_request::AssistantRequest,
    sqlite_operations::LedgerResult,
};

pub struct ProducerPublication {
    pub drafts: Vec<LedgerRowDraft>,
    pub commands: Vec<PendingGarconCommand>,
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

pub struct CommittedChatIdRequest<'a> {
    pub request_ordinal: u64,
    pub at: &'a str,
}

impl ProducerPublication {
    pub(crate) fn committed_chat_id_requests<'a>(
        &'a self,
        rows: &'a [LedgerRow],
    ) -> LedgerResult<Vec<CommittedChatIdRequest<'a>>> {
        self.commands
            .iter()
            .map(|item| {
                let row = committed_request_row(rows, item.request_draft_index)?;
                Ok(CommittedChatIdRequest {
                    request_ordinal: row.ordinal,
                    at: &row.at,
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

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingGarconCommand {
    pub command: GarconEdgeCommand,
    pub at: String,
    pub request_draft_index: usize,
}

pub fn canonicalize_garcon_producer_rows(rows: Vec<AgentProducedRow>) -> ProducerPublication {
    canonicalize(rows, false)
}

pub fn canonicalize_managed_producer_rows(rows: Vec<AgentProducedRow>) -> ProducerPublication {
    canonicalize(rows, true)
}

fn canonicalize(
    rows: Vec<AgentProducedRow>,
    accepts_workflow_signals: bool,
) -> ProducerPublication {
    let mut publication = ProducerPublication {
        drafts: Vec::with_capacity(rows.len()),
        commands: Vec::new(),
        workflow_signal_rejected: false,
        emit_only: accepts_workflow_signals,
        scripts: Vec::new(),
    };
    for AgentProducedRow {
        message,
        provider_meta,
    } in rows
    {
        let at = message_timestamp(&message);
        if let ChatMessage::Assistant(assistant) = &message
            && let Some((request, remaining)) = AssistantRequest::extract(assistant)
        {
            if let Some(remaining) = remaining {
                publication.drafts.push(provider_draft(
                    at.into(),
                    ChatMessage::Assistant(remaining),
                    provider_meta,
                ));
            }
            let index = publication.drafts.len();
            publication.drafts.push(request.notice(at));
            match request {
                AssistantRequest::Script(source) => {
                    publication.workflow_signal_rejected |=
                        accepts_workflow_signals && matches!(source, Err(ScriptFrameError::Mixed));
                    publication.scripts.push(PendingScript {
                        index,
                        source: source.map(str::to_owned),
                    });
                }
                AssistantRequest::ChatId => publication.commands.push(PendingGarconCommand {
                    command: GarconEdgeCommand::GetChatId,
                    at: at.into(),
                    request_draft_index: index,
                }),
            }
        } else {
            publication
                .drafts
                .push(provider_draft(at.into(), message, provider_meta));
        }
    }
    publication
}

pub enum GarconCommandDispatch<'a> {
    ChatIdRequest {
        chat_id: &'a str,
        view_id: &'a TranscriptViewId,
        run_id: Option<&'a str>,
        at: &'a str,
        request_ordinal: u64,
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
    for pending in &publication.commands {
        let row = committed_request_row(committed_rows, pending.request_draft_index)?;
        dispatch(GarconCommandDispatch::ChatIdRequest {
            chat_id,
            view_id,
            run_id,
            at: &pending.at,
            request_ordinal: row.ordinal,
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

pub(crate) fn provider_draft(
    at: String,
    message: ChatMessage,
    provider_meta: Option<Opaque>,
) -> LedgerRowDraft {
    LedgerRowDraft {
        at,
        provider_meta,
        data: LedgerRowData::ProviderRow { message },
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
