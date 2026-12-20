use std::rc::Rc;

use garcon_contract::{
    chat_command_contracts::{
        CommandAcceptedResponse, CommandStatus, QueueEntryCreateCommandRequest,
        QueueEntryDeleteCommandRequest, QueueEntryMoveCommandRequest, QueueEntryPlacement,
        QueueEntryReplaceCommandRequest,
    },
    chat_id::ChatId,
    error_codes::ErrorCode,
    script_permissions::ScriptTurnProfile,
};
use garcon_interface::domain_error::DomainError;
use garcon_js::{Number, json::Opaque};
use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    chat_command_settlement::ChatCommandSettlement,
    command_ledger::{
        CommandLedger, CommandLedgerRecord, CommandLedgerStatus, LedgerAcceptInput,
        LedgerAcceptResult,
    },
    command_support::{
        CommandSupport, accepted_record, assert_content, command_result_from_record,
        require_queue_entry_id, require_request_id, validation,
    },
    control_projection::ClientChatExecutionControlState,
    control_state::{StoredChatExecutionControlState, to_client_chat_execution_control_state},
    queued_handoffs::{QueueOwnerSource, QueuedHandoffs},
    registered_execution_commands::chat_execution_policy,
    types::{
        AcceptedExecutionCommand, AcceptedQueueCreate, AcceptedQueueDelete, AcceptedQueueMove,
        AcceptedQueueReplace, ChatExecutionCommands, ExecutionOperationResult,
        QueueEntryMutationCode, QueueEntryMutationError,
    },
};
use garcon_remote_client::directory::AgentDirectory;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueEntryResponse {
    #[serde(flatten)]
    pub accepted: CommandAcceptedResponse,
    pub entry_id: String,
    pub control: ClientChatExecutionControlState,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueMutationResponse {
    pub success: bool,
    pub chat_id: ChatId,
    pub control: ClientChatExecutionControlState,
}

pub enum QueueAction {
    Clear,
    Pause,
    Resume { pause_id: String },
}

pub struct QueueCommands {
    pub support: CommandSupport,
    pub queue: Rc<dyn ChatExecutionCommands>,
    pub ledger: Rc<CommandLedger>,
    pub directory: Rc<AgentDirectory>,
    pub new_id: Rc<dyn Fn() -> String>,
    pub handoffs: Option<Rc<QueuedHandoffs>>,
}

impl QueueCommands {
    pub async fn create(
        self: &Rc<Self>,
        input: QueueEntryCreateCommandRequest,
    ) -> ExecutionOperationResult<QueueEntryResponse> {
        self.create_with_profile(input, ScriptTurnProfile::Unattended)
            .await
    }

    pub async fn create_browser(
        self: &Rc<Self>,
        input: QueueEntryCreateCommandRequest,
    ) -> ExecutionOperationResult<QueueEntryResponse> {
        self.create_with_profile(input, ScriptTurnProfile::Interactive)
            .await
    }

    async fn create_with_profile(
        self: &Rc<Self>,
        input: QueueEntryCreateCommandRequest,
        profile: ScriptTurnProfile,
    ) -> ExecutionOperationResult<QueueEntryResponse> {
        self.support.require_chat(input.chat_id.as_str())?;
        assert_content(&input.content, input.images.as_deref())?;
        let acceptance = create_input(&input, &(self.new_id)())?;
        if self.pending_handoff(&input.chat_id)
            && needs_queue_admission(self.ledger.observe(&acceptance).await?.as_ref())
        {
            return Err(DomainError::new_ownership_transfer_pending().into());
        }
        let owner = self.clone();
        self.support
            .with_chat_mutation_lock(input.chat_id.clone(), move |deadline| async move {
                owner
                    .create_entry_locked(
                        input,
                        acceptance,
                        deadline,
                        QueueOwnerSource::Tail,
                        profile,
                    )
                    .await
            })
            .await
    }

    fn pending_handoff(&self, chat: &str) -> bool {
        self.handoffs
            .as_ref()
            .is_some_and(|owner| owner.has_pending(chat))
    }

    pub async fn create_scheduled_locked(
        &self,
        input: QueueEntryCreateCommandRequest,
        deadline: f64,
    ) -> ExecutionOperationResult<QueueEntryResponse> {
        let acceptance = create_input(&input, &(self.new_id)())?;
        self.create_entry_locked(
            input,
            acceptance,
            deadline,
            QueueOwnerSource::Chat,
            ScriptTurnProfile::Unattended,
        )
        .await
    }

    async fn create_entry_locked(
        &self,
        input: QueueEntryCreateCommandRequest,
        acceptance: LedgerAcceptInput,
        deadline: f64,
        source: QueueOwnerSource,
        profile: ScriptTurnProfile,
    ) -> ExecutionOperationResult<QueueEntryResponse> {
        self.support.require_chat(&input.chat_id)?;
        let observed = self.ledger.observe(&acceptance).await?;
        let needs_admission = needs_queue_admission(observed.as_ref());
        if needs_admission && self.pending_handoff(&input.chat_id) {
            return Err(DomainError::new_ownership_transfer_pending().into());
        }
        if matches!(source, QueueOwnerSource::Tail) {
            self.support
                .assert_current_transcript_view(&input.chat_id, &input.transcript_view_id)
                .await?;
        }
        if needs_admission {
            self.assert_queue_selection(&input)?;
            if self.handoffs.is_none()
                && (input.handoff.is_some() || input.permission_confirmation.is_some())
            {
                return Err(validation(
                    ErrorCode::OPERATION_UNSUPPORTED,
                    "Queued agent switches are unavailable.",
                    409,
                )
                .into());
            }
        }
        let owner = if needs_admission && let Some(handoffs) = &self.handoffs {
            let control = self
                .queue
                .read_chat_execution_control(&input.chat_id)
                .await?;
            handoffs
                .plan_enqueue(&input, &control, source, profile, deadline)
                .await?
        } else {
            None
        };
        let accepted = match observed {
            Some(accepted) => accepted,
            None => self.ledger.accept(&acceptance).await?,
        };
        let (record, duplicate) = accepted_record(accepted)?;
        let entry_id = record
            .entry_id
            .clone()
            .or(acceptance.entry_id)
            .ok_or("Missing queue entry identity")?;
        if duplicate && record.status != CommandLedgerStatus::Accepted {
            let control = self
                .queue
                .read_chat_execution_control(input.chat_id.as_str())
                .await?;
            check_replayed_queue_receipt(&record, &control)?;
            return Ok(entry_response(
                record,
                input.chat_id,
                true,
                entry_id,
                &control,
            ));
        }
        let result = self
            .queue
            .enqueue_accepted(AcceptedQueueCreate {
                owner,
                expected_queue_destination: input.expected_queue_destination,
                handoff: input.handoff.map(Box::new),
                command: accepted_command(&record, &input.chat_id, entry_id),
                content: input.content,
                images: input.images.unwrap_or_default(),
                client_message_id: input.client_message_id,
                transcript_view_id: input.transcript_view_id,
                excluded_resend_ordinals: input
                    .excluded_resend_ordinals
                    .map(|ordinals| ordinals.into_iter().map(|n| Number(n as f64)).collect()),
                script_profile: profile,
                settlement: Rc::new(ChatCommandSettlement::new(self.ledger.clone())),
                admission_deadline: Some(deadline),
            })
            .await?;
        Ok(entry_response(
            record,
            input.chat_id,
            duplicate || result.value.duplicate,
            result.value.entry_id,
            &result.control,
        ))
    }

    pub async fn replace(
        self: &Rc<Self>,
        input: QueueEntryReplaceCommandRequest,
    ) -> ExecutionOperationResult<QueueEntryResponse> {
        self.support.require_chat(input.chat_id.as_str())?;
        let entry = require_queue_entry_id(&input.entry_id, "entryId")?.to_owned();
        if input.expected_revision == 0 {
            return Err(validation(
                ErrorCode::VALIDATION_FAILED,
                "expectedRevision must be a positive integer",
                400,
            )
            .into());
        }
        self.edit(
            input.chat_id,
            input.client_request_id,
            entry,
            Edit::Replace {
                content: input.content,
                expected_revision: input.expected_revision,
            },
        )
        .await
    }

    pub async fn delete(
        self: &Rc<Self>,
        input: QueueEntryDeleteCommandRequest,
    ) -> ExecutionOperationResult<QueueEntryResponse> {
        self.support.require_chat(input.chat_id.as_str())?;
        let entry = require_queue_entry_id(&input.entry_id, "entryId")?.to_owned();
        self.edit(input.chat_id, input.client_request_id, entry, Edit::Delete)
            .await
    }

    pub async fn move_entry(
        self: &Rc<Self>,
        input: QueueEntryMoveCommandRequest,
    ) -> ExecutionOperationResult<QueueEntryResponse> {
        self.support.require_chat(input.chat_id.as_str())?;
        let entry = require_queue_entry_id(&input.entry_id, "entryId")?.to_owned();
        let target = require_queue_entry_id(&input.target_entry_id, "targetEntryId")?.to_owned();
        if entry == target {
            return Err(validation(
                ErrorCode::VALIDATION_FAILED,
                "entryId and a different targetEntryId are required",
                400,
            )
            .into());
        }
        let safe = |number| garcon_js::is_safe_integer(number as f64);
        if !safe(input.expected_reorder_revision)
            || input.expected_source_revision == 0
            || !safe(input.expected_source_revision)
            || input.expected_target_revision == 0
            || !safe(input.expected_target_revision)
        {
            return Err(validation(
                ErrorCode::VALIDATION_FAILED,
                "Move revisions are invalid",
                400,
            )
            .into());
        }
        self.edit(
            input.chat_id,
            input.client_request_id,
            entry,
            Edit::Move {
                target,
                placement: input.placement,
                reorder: input.expected_reorder_revision,
                source: input.expected_source_revision,
                revision: input.expected_target_revision,
            },
        )
        .await
    }

    pub async fn mutate(
        self: &Rc<Self>,
        chat_id: ChatId,
        action: QueueAction,
    ) -> ExecutionOperationResult<QueueMutationResponse> {
        self.support.require_chat(chat_id.as_str())?;
        let owner = self.clone();
        self.support
            .with_chat_mutation_lock(chat_id.clone(), move |_| async move {
                let chat = chat_id.as_str();
                let control = match action {
                    QueueAction::Clear => owner.queue.clear_chat_queue(chat).await?,
                    QueueAction::Pause => owner.queue.pause_chat_queue(chat).await?,
                    QueueAction::Resume { pause_id } => {
                        if pause_id.is_empty() {
                            return Err(validation(
                                ErrorCode::VALIDATION_FAILED,
                                "pauseId is required",
                                400,
                            )
                            .into());
                        }
                        owner.queue.resume_and_drain(chat, &pause_id).await?
                    }
                };
                Ok(QueueMutationResponse {
                    success: true,
                    chat_id,
                    control: to_client_chat_execution_control_state(&control),
                })
            })
            .await
    }

    async fn edit(
        self: &Rc<Self>,
        chat: ChatId,
        request_id: String,
        entry: String,
        edit: Edit,
    ) -> ExecutionOperationResult<QueueEntryResponse> {
        let owner = self.clone();
        self.support
            .with_chat_mutation_lock(chat.clone(), move |_| async move {
                let (kind, payload) = edit.payload(&chat, &entry);
                let accepted = owner
                    .ledger
                    .accept(&accept_input(kind, &chat, &request_id, &entry, payload)?)
                    .await?;
                let (record, duplicate) = accepted_record(accepted)?;
                if duplicate && record.status != CommandLedgerStatus::Accepted {
                    let control = owner
                        .queue
                        .read_chat_execution_control(chat.as_str())
                        .await?;
                    check_replayed_queue_receipt(&record, &control)?;
                    let id = record.entry_id.clone().unwrap_or(entry);
                    return Ok(entry_response(record, chat, true, id, &control));
                }
                let command = accepted_command(&record, &chat, entry.clone());
                let settlement = Rc::new(ChatCommandSettlement::new(owner.ledger.clone()));
                let (applied, control) = match edit {
                    Edit::Replace {
                        content,
                        expected_revision,
                    } => {
                        let result = owner
                            .queue
                            .replace_accepted(AcceptedQueueReplace {
                                command,
                                content,
                                expected_revision,
                                settlement,
                            })
                            .await?;
                        (result.value.duplicate, result.control)
                    }
                    Edit::Delete => {
                        let result = owner
                            .queue
                            .delete_accepted(AcceptedQueueDelete {
                                command,
                                settlement,
                            })
                            .await?;
                        (result.duplicate, result.control)
                    }
                    Edit::Move {
                        target,
                        placement,
                        reorder,
                        source,
                        revision,
                    } => {
                        let result = owner
                            .queue
                            .move_accepted(AcceptedQueueMove {
                                command,
                                target_entry_id: target,
                                placement,
                                expected_reorder_revision: reorder,
                                expected_source_revision: source,
                                expected_target_revision: revision,
                                settlement,
                            })
                            .await?;
                        (result.duplicate, result.control)
                    }
                };
                Ok(entry_response(
                    record,
                    chat,
                    duplicate || applied,
                    entry,
                    &control,
                ))
            })
            .await
    }

    fn assert_queue_selection(
        &self,
        input: &QueueEntryCreateCommandRequest,
    ) -> ExecutionOperationResult<()> {
        let chat_id = input.chat_id.as_str();
        let chat =
            self.support.chats.get_chat(chat_id).ok_or_else(|| {
                validation(ErrorCode::SESSION_NOT_FOUND, "Session not found", 404)
            })?;
        if input
            .expected_agent_ownership_epoch
            .as_ref()
            .is_some_and(|expected| expected != &chat.agent_ownership_epoch)
        {
            return Err(validation(
                ErrorCode::STALE_CHAT_OWNERSHIP,
                "Chat ownership changed before the message was queued.",
                409,
            )
            .into());
        }
        if input
            .expected_agent_id
            .as_ref()
            .is_some_and(|expected| expected != &chat.agent_id)
        {
            return Err(validation(
                ErrorCode::EXPECTED_AGENT_MISMATCH,
                "Chat agent changed before the message was queued.",
                409,
            )
            .into());
        }
        if input
            .expected_model
            .as_ref()
            .is_some_and(|expected| expected != &chat.model)
            && chat_execution_policy(&self.support.chats, &self.directory, chat_id)?
                == garcon_contract::agents::AgentExecutionPolicy::Literal
        {
            return Err(validation(
                ErrorCode::VALIDATION_FAILED,
                "Execution mode changed before the message was queued.",
                409,
            )
            .into());
        }
        Ok(())
    }
}

enum Edit {
    Replace {
        content: String,
        expected_revision: u64,
    },
    Delete,
    Move {
        target: String,
        placement: QueueEntryPlacement,
        reorder: u64,
        source: u64,
        revision: u64,
    },
}

impl Edit {
    fn payload(&self, chat: &ChatId, entry: &str) -> (&'static str, Value) {
        match self {
            Self::Replace {
                content,
                expected_revision,
            } => (
                "queue-entry-replace",
                json!({"chatId":chat,"entryId":entry,"content":content,"expectedRevision":expected_revision}),
            ),
            Self::Delete => ("queue-entry-delete", json!({"chatId":chat,"entryId":entry})),
            Self::Move {
                target,
                placement,
                reorder,
                source,
                revision,
            } => (
                "queue-entry-move",
                json!({"chatId":chat,"entryId":entry,"targetEntryId":target,"placement":placement,
                "expectedReorderRevision":reorder,"expectedSourceRevision":source,"expectedTargetRevision":revision}),
            ),
        }
    }
}

fn needs_queue_admission(receipt: Option<&LedgerAcceptResult>) -> bool {
    receipt.is_none_or(|result| {
        matches!(result, LedgerAcceptResult::Duplicate { record }
            if record.status == CommandLedgerStatus::Accepted)
    })
}

fn create_input(
    input: &QueueEntryCreateCommandRequest,
    entry: &str,
) -> ExecutionOperationResult<LedgerAcceptInput> {
    let mut payload = json!({
        "chatId": input.chat_id,
        "transcriptViewId": input.transcript_view_id,
        "clientMessageId": input.client_message_id,
        "excludedResendOrdinals": input.excluded_resend_ordinals,
        "content": input.content,
        "images": input.images,
        "expectedModel": input.expected_model,
        "expectedAgentId": input.expected_agent_id,
        "expectedAgentOwnershipEpoch": input.expected_agent_ownership_epoch,
        "handoff": input.handoff,
        "expectedQueueDestination": input.expected_queue_destination,
    });
    if let Some(fields) = payload.as_object_mut() {
        fields.retain(|_, value| !value.is_null());
    }
    accept_input(
        "queue-entry-create",
        &input.chat_id,
        &input.client_request_id,
        entry,
        payload,
    )
}

fn accept_input(
    kind: &str,
    chat: &ChatId,
    request: &str,
    entry: &str,
    payload: Value,
) -> ExecutionOperationResult<LedgerAcceptInput> {
    Ok(LedgerAcceptInput {
        command_type: kind.into(),
        chat_id: chat.as_str().into(),
        client_request_id: require_request_id(request)?.into(),
        payload: Opaque::from_value(payload),
        turn_id: None,
        entry_id: Some(entry.into()),
    })
}

fn accepted_command(
    record: &CommandLedgerRecord,
    chat: &ChatId,
    entry: String,
) -> AcceptedExecutionCommand<String> {
    AcceptedExecutionCommand {
        key: record.key.clone(),
        chat_id: chat.clone(),
        client_request_id: record.client_request_id.clone(),
        turn_id: None,
        entry_id: entry,
    }
}

fn entry_response(
    record: CommandLedgerRecord,
    chat: ChatId,
    duplicate: bool,
    entry_id: String,
    control: &StoredChatExecutionControlState,
) -> QueueEntryResponse {
    let status = if duplicate {
        CommandStatus::Duplicate
    } else {
        CommandStatus::Accepted
    };
    QueueEntryResponse {
        accepted: command_result_from_record(record, chat, status),
        entry_id,
        control: to_client_chat_execution_control_state(control),
    }
}

fn check_replayed_queue_receipt(
    record: &CommandLedgerRecord,
    control: &StoredChatExecutionControlState,
) -> ExecutionOperationResult<()> {
    if record.status != CommandLedgerStatus::Rejected {
        return Ok(());
    }
    let message = record
        .error()
        .map_or("The queued message was rejected.", String::as_str);
    match mutation_code(record.error_code().map(String::as_str)) {
        Some(code) => Err(QueueEntryMutationError::new(code, message, control).into()),
        None => Err(validation(ErrorCode::VALIDATION_FAILED, message, 409).into()),
    }
}

fn mutation_code(code: Option<&str>) -> Option<QueueEntryMutationCode> {
    Some(match code? {
        "QUEUE_ENTRY_NOT_FOUND" => QueueEntryMutationCode::NotFound,
        "QUEUE_ENTRY_ALREADY_SENT" => QueueEntryMutationCode::AlreadySent,
        "QUEUE_ENTRY_IN_FLIGHT" => QueueEntryMutationCode::InFlight,
        "QUEUE_ENTRY_REVISION_CONFLICT" => QueueEntryMutationCode::RevisionConflict,
        "QUEUE_ENTRY_REORDER_CONFLICT" => QueueEntryMutationCode::ReorderConflict,
        "OPERATION_UNSUPPORTED" => QueueEntryMutationCode::UnsupportedOrder,
        "STALE_CHAT_OWNERSHIP" => QueueEntryMutationCode::StaleDestination,
        _ => return None,
    })
}
