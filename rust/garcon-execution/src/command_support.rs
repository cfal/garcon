//! Shared admission helpers for registry-backed chat commands.

use std::{future::Future, rc::Rc};

use garcon_base::{interactive_deadline::interactive_deadline_at, keyed_lock::KeyedLock};
use garcon_chats::store::ChatRegistry;
use garcon_contract::{
    chat_command_contracts::{CommandAcceptedResponse, CommandStatus},
    chat_id::ChatId,
    command_request_validation::{COMMAND_CORRELATION_ID_MAX_BYTES, QUEUE_ENTRY_ID_MAX_BYTES},
    error_codes::ErrorCode,
    ws_requests::AgentCommandImage,
};
use garcon_js::trim;
use garcon_ledger::view_reader::TranscriptViewAdoption;

use crate::{
    command_ledger::CommandLedgerRecord, command_validation_error::CommandValidationError,
    types::ExecutionOperationResult,
};

#[derive(Clone)]
pub struct CommandSupport {
    pub chats: Rc<ChatRegistry>,
    pub adoption: Rc<dyn TranscriptViewAdoption>,
    pub chat_mutation_lock: Rc<KeyedLock>,
    pub now: Rc<dyn Fn() -> f64>,
}

impl CommandSupport {
    pub(crate) fn require_chat(&self, chat_id: &str) -> Result<(), CommandValidationError> {
        if !self.chats.has_chat(chat_id) {
            return Err(validation(
                ErrorCode::SESSION_NOT_FOUND,
                "Session not found",
                404,
            ));
        }
        Ok(())
    }

    pub(crate) async fn assert_current_transcript_view(
        &self,
        chat_id: &str,
        requested: &str,
    ) -> ExecutionOperationResult<()> {
        let current = self.adoption.ensure(chat_id, None).await?.view_id;
        if current.as_str() != requested {
            return Err(validation(
                ErrorCode::STALE_TRANSCRIPT_VIEW,
                format!("Transcript view {requested} was replaced by {current}"),
                409,
            )
            .into());
        }
        Ok(())
    }

    pub(crate) async fn with_chat_mutation_lock<T: 'static, F, Fut>(
        &self,
        chat_id: ChatId,
        work: F,
    ) -> ExecutionOperationResult<T>
    where
        F: FnOnce(f64) -> Fut + 'static,
        Fut: Future<Output = ExecutionOperationResult<T>> + 'static,
    {
        let deadline = interactive_deadline_at((self.now)());
        let lock = self.chat_mutation_lock.clone();
        // The operation keeps the lock through settlement after a request drops.
        tokio::task::spawn_local(async move {
            lock.run_exclusive(&format!("chat:{chat_id}"), || work(deadline), None)
                .await?
        })
        .await?
    }
}

pub(crate) fn assert_content(
    command: &str,
    images: Option<&[AgentCommandImage]>,
) -> Result<(), CommandValidationError> {
    if trim(command).is_empty() && images.is_none_or(<[_]>::is_empty) {
        return Err(validation(
            ErrorCode::VALIDATION_FAILED,
            "command or attachments are required",
            400,
        ));
    }
    Ok(())
}

pub(crate) fn require_request_id(value: &str) -> Result<&str, CommandValidationError> {
    require_bounded_id(value, "clientRequestId", COMMAND_CORRELATION_ID_MAX_BYTES)
}

pub(crate) fn require_message_id(value: &str) -> Result<&str, CommandValidationError> {
    require_bounded_id(value, "clientMessageId", COMMAND_CORRELATION_ID_MAX_BYTES)
}

pub(crate) fn require_queue_entry_id<'a>(
    value: &'a str,
    field: &str,
) -> Result<&'a str, CommandValidationError> {
    require_bounded_id(value, field, QUEUE_ENTRY_ID_MAX_BYTES)
}

fn require_bounded_id<'a>(
    value: &'a str,
    field: &str,
    max: usize,
) -> Result<&'a str, CommandValidationError> {
    let normalized = trim(value);
    if normalized.is_empty() {
        return Err(validation(
            ErrorCode::VALIDATION_FAILED,
            format!("{field} is required"),
            400,
        ));
    }
    if normalized.len() > max {
        return Err(validation(
            ErrorCode::VALIDATION_FAILED,
            format!("{field} must be at most {max} bytes"),
            400,
        ));
    }
    Ok(normalized)
}

pub(crate) fn validation(
    code: ErrorCode,
    message: impl Into<String>,
    status: u16,
) -> CommandValidationError {
    CommandValidationError::new(code, message, status, false)
}

pub(crate) fn command_result_from_record(
    record: CommandLedgerRecord,
    chat_id: ChatId,
    status: CommandStatus,
) -> CommandAcceptedResponse {
    CommandAcceptedResponse {
        success: true,
        command_type: record.command_type,
        client_request_id: record.client_request_id,
        chat_id: Some(chat_id),
        turn_id: record.turn_id,
        status,
        accepted_at: record.accepted_at,
        tag_mutation: None,
    }
}
