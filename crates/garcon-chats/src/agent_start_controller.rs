use std::error::Error;

use garcon_contract::{
    error_codes::ErrorCode,
    garcon_agent_result::AgentPreambleRejectionReason,
    start_selection::{ResolvedStartSelection, StartSelectionErrorCode},
};
use garcon_ledger::contracts::TranscriptViewId;

pub struct AgentStartRequest<'a> {
    pub selection: ResolvedStartSelection,
    pub agent_id: &'a str,
    pub executor_id: &'a str,
    pub chat_id: &'a str,
    pub parent_chat_id: &'a str,
    pub source_view_id: &'a TranscriptViewId,
    pub client_request_id: String,
    pub client_message_id: String,
    pub command: &'a str,
    pub project_path: &'a str,
    pub title: Option<&'a str>,
    pub transcript_snapshot: Option<AgentStartSnapshot<'a>>,
}

pub struct AgentStartSnapshot<'a> {
    pub source_chat_id: &'a str,
    pub view_id: &'a TranscriptViewId,
    pub ordinal: u64,
}

pub struct AcceptedAgentStart {
    pub turn_id: String,
    pub start: Box<dyn FnOnce()>,
}

pub enum AgentStartRejection {
    ProjectUnavailable,
    Selection(StartSelectionErrorCode),
    DomainOrValidation(ErrorCode),
    Other,
}

pub enum AgentStartFailureKind {
    Compensated(AgentStartRejection),
    Preamble(AgentPreambleRejectionReason),
    AggregateOrRenamed,
    Rejected(AgentStartRejection),
}

pub struct AgentStartFailure {
    pub kind: AgentStartFailureKind,
    pub cause: Box<dyn Error>,
}
