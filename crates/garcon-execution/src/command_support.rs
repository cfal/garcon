//! Shared admission helpers for registry-backed chat commands.

use std::{future::Future, rc::Rc};

use futures::FutureExt;
use garcon_base::{interactive_deadline::interactive_deadline_at, keyed_lock::KeyedLock};
use garcon_chats::store::ChatRegistry;
use garcon_contract::{
    async_user_questions::{AsyncQuestionReply, async_question_reply_text},
    chat_command_contracts::{CommandAcceptedResponse, CommandStatus},
    chat_id::ChatId,
    chat_types::ChatMessage,
    command_request_validation::{COMMAND_CORRELATION_ID_MAX_BYTES, QUEUE_ENTRY_ID_MAX_BYTES},
    error_codes::ErrorCode,
    ws_requests::AgentCommandImage,
};
use garcon_js::{json::map_json_string_chunks, trim};
use garcon_ledger::{
    contracts::{LedgerRow, LedgerRowData, TranscriptView, TranscriptViewId},
    store::TranscriptLedgerStore,
    view_reader::TranscriptViewAdoption,
};
use serde_json::Value;
use tokio_util::task::TaskTracker;

use crate::{
    command_ledger::{CommandLedgerRecord, CommandLedgerStatus, LedgerAcceptResult},
    command_validation_error::CommandValidationError,
    types::ExecutionOperationResult,
};

#[derive(Clone)]
pub struct CommandSupport {
    pub chats: Rc<ChatRegistry>,
    pub adoption: Rc<dyn TranscriptViewAdoption>,
    pub transcripts: Rc<TranscriptLedgerStore>,
    pub chat_mutation_lock: Rc<KeyedLock>,
    pub now: Rc<dyn Fn() -> f64>,
    pub tasks: TaskTracker,
}

impl CommandSupport {
    pub async fn drain(&self) {
        self.tasks.close();
        self.tasks.wait().await;
    }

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
        let current = self.current_transcript_view(chat_id).await?.view_id;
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

    pub(crate) async fn current_transcript_view(
        &self,
        chat_id: &str,
    ) -> ExecutionOperationResult<TranscriptView> {
        if self.transcripts.uses_managed_residency() {
            let key = self.transcripts.capture_chat_key(chat_id)?;
            self.adoption.ensure(&key, None).await
        } else {
            self.adoption.ensure_unmanaged(chat_id, None).await
        }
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
        self.with_chat_mutation_locks(std::slice::from_ref(&chat_id), work)
            .await
    }

    pub async fn with_chat_mutation_locks<T: 'static, F, Fut>(
        &self,
        chat_ids: &[ChatId],
        work: F,
    ) -> ExecutionOperationResult<T>
    where
        F: FnOnce(f64) -> Fut + 'static,
        Fut: Future<Output = ExecutionOperationResult<T>> + 'static,
    {
        let deadline = interactive_deadline_at((self.now)());
        let lock = self.chat_mutation_lock.clone();
        let keys: Vec<_> = chat_ids.iter().map(|id| format!("chat:{id}")).collect();
        let mut operation = Box::pin(self.tasks.track_future(async move {
            let keys: Vec<_> = keys.iter().map(String::as_str).collect();
            lock.run_exclusive_many(&keys, || work(deadline)).await
        }));
        // Enter the FIFO lock on this turn, as KeyedPromiseLock does.
        if let Some(result) = operation.as_mut().now_or_never() {
            return result;
        }
        // The operation keeps the lock through settlement after a request drops.
        tokio::task::spawn_local(operation).await?
    }

    pub fn throw_recorded_execution_failure(
        &self,
        record: &CommandLedgerRecord,
    ) -> Result<(), CommandValidationError> {
        if !matches!(
            record.status,
            CommandLedgerStatus::Failed | CommandLedgerStatus::Rejected
        ) {
            return Ok(());
        }
        let code = match record.error_code().map(String::as_str) {
            Some("PREAMBLE_SLASH_COMMAND_BLOCKED") => {
                Some(ErrorCode::PREAMBLE_SLASH_COMMAND_BLOCKED)
            }
            Some("PREAMBLE_SELECTION_COMPOSITION_INVALID") => {
                Some(ErrorCode::PREAMBLE_SELECTION_COMPOSITION_INVALID)
            }
            _ => None,
        };
        let message = record
            .error()
            .map_or("The previous execution did not complete", String::as_str);
        Err(validation(
            code.unwrap_or(ErrorCode::INTERNAL_ERROR),
            message,
            if code.is_some() { 422 } else { 409 },
        ))
    }
}

pub(crate) fn include_raw_command_identity(
    payload: &mut Value,
    raw_command: Option<&str>,
) -> ExecutionOperationResult<()> {
    if let Some(source) = raw_command {
        // The decoded text cannot distinguish lone surrogates from U+FFFD.
        payload["rawCommand"] =
            Value::String(map_json_string_chunks(source, |chunk, _| Ok(chunk.into()))?);
    }
    Ok(())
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

pub(crate) struct QuestionReplyInput<'a> {
    pub chat_id: &'a str,
    pub transcript_view_id: &'a str,
    pub content: &'a str,
    pub expected_agent_id: Option<&'a str>,
    pub expected_epoch: Option<&'a str>,
    pub reply: Option<&'a AsyncQuestionReply>,
}

pub(crate) async fn assert_question_reply(
    chats: &ChatRegistry,
    transcripts: &Rc<TranscriptLedgerStore>,
    input: QuestionReplyInput<'_>,
) -> ExecutionOperationResult<()> {
    if input.reply.is_none() {
        return Ok(());
    }
    let managed = transcripts.uses_managed_residency();
    let pin = if managed {
        assert_question_owner(chats, &input)?;
        let key = transcripts.capture_chat_key(input.chat_id)?;
        transcripts.probe_existing_pinned(&key).await?
    } else {
        None
    };
    assert_question_reply_with(
        chats,
        input,
        |chat| {
            if !managed || pin.is_some() {
                transcripts.current_view(chat)
            } else {
                Ok(None)
            }
        },
        |chat| Ok(transcripts.high_watermark(chat)?.ordinal),
        |chat, view, after, through, limit| {
            transcripts.replay_rows(chat, view, after, through, limit)
        },
    )
}

fn assert_question_owner(
    chats: &ChatRegistry,
    input: &QuestionReplyInput<'_>,
) -> ExecutionOperationResult<()> {
    if chats.get_chat(input.chat_id).is_none_or(|chat| {
        input.expected_agent_id != Some(chat.agent_id.as_str())
            || input.expected_epoch != Some(chat.agent_ownership_epoch.as_str())
    }) {
        return Err(validation(
            ErrorCode::STALE_CHAT_OWNERSHIP,
            "The question belongs to a previous chat owner",
            409,
        )
        .into());
    }
    Ok(())
}

fn assert_question_reply_with(
    chats: &ChatRegistry,
    input: QuestionReplyInput<'_>,
    current_view: impl FnOnce(&str) -> ExecutionOperationResult<Option<TranscriptView>>,
    high_watermark: impl FnOnce(&str) -> ExecutionOperationResult<u64>,
    replay_rows: impl FnOnce(
        &str,
        &TranscriptViewId,
        u64,
        u64,
        u64,
    ) -> ExecutionOperationResult<Vec<LedgerRow>>,
) -> ExecutionOperationResult<()> {
    let Some(reply) = input.reply else {
        return Ok(());
    };
    let chat_id = input.chat_id;
    assert_question_owner(chats, &input)?;
    let invalid_source = || {
        validation(
            ErrorCode::VALIDATION_FAILED,
            "The question source or reply text is invalid",
            400,
        )
    };
    let view = current_view(chat_id)?;
    let (Some(source), Some(view)) = (reply.source.as_ref(), view) else {
        return Err(invalid_source().into());
    };
    if source.chat_id != chat_id
        || source.transcript_view_id != input.transcript_view_id
        || view.view_id.as_str() != source.transcript_view_id
        || source.ordinal < view.content_start_ordinal
        || source.ordinal > high_watermark(chat_id)?
        || input.content != async_question_reply_text(reply)
    {
        return Err(invalid_source().into());
    }
    let rows = replay_rows(
        chat_id,
        &view.view_id,
        source.ordinal.saturating_sub(1),
        source.ordinal,
        1,
    )?;
    if let Some(LedgerRowData::ProviderRow {
        message: ChatMessage::Assistant(message),
    }) = rows.first().map(|row| &row.data)
        && let Some(questions) = &message.questions
        && questions
            .questions
            .iter()
            .find(|question| question.id == reply.question_id)
            .is_some_and(|question| question.prompt == reply.question)
    {
        return Ok(());
    }
    Err(validation(
        ErrorCode::VALIDATION_FAILED,
        "The source does not contain this question",
        400,
    )
    .into())
}

#[cfg(test)]
mod question_reply_tests;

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

pub(crate) fn idempotency_conflict() -> CommandValidationError {
    validation(
        ErrorCode::IDEMPOTENCY_CONFLICT,
        "clientRequestId was reused with different payload",
        409,
    )
}

pub(crate) fn accepted_record(
    accepted: LedgerAcceptResult,
) -> Result<(CommandLedgerRecord, bool), CommandValidationError> {
    match accepted {
        LedgerAcceptResult::Accepted { record } => Ok((record, false)),
        LedgerAcceptResult::Duplicate { record } => Ok((record, true)),
        LedgerAcceptResult::Conflict { .. } => Err(idempotency_conflict()),
    }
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
