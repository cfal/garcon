use std::error::Error;

use garcon_contract::{error_codes::ErrorCode, garcon_agent_result::AgentPreambleRejectionReason};
use garcon_ledger::contracts::TranscriptViewId;

pub struct AgentResumeRequest<'a> {
    pub source_chat_id: &'a str,
    pub source_view_id: &'a TranscriptViewId,
    pub chat_id: &'a str,
    pub command: &'a str,
    pub client_request_id: String,
    pub client_message_id: String,
}

pub enum AgentResumeFailureKind {
    Preparation,
    Preamble(AgentPreambleRejectionReason),
    DomainOrValidation(ErrorCode),
    Unknown,
}

pub struct AgentResumeFailure {
    pub kind: AgentResumeFailureKind,
    pub cause: Box<dyn Error>,
}
