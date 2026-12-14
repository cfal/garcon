use std::{cell::RefCell, rc::Rc};

use async_trait::async_trait;
use garcon_chats::registry_contracts::ChatRegistryEntry;
use garcon_contract::{
    chat_command_contracts::{
        ForkChatCommandRequest, ForkChatResponse, ForkRunCommandRequest, ForkRunCommandResponse,
    },
    chat_id::ChatId,
    error_codes::ErrorCode,
    execution_defaults::{is_thinking_mode_supported, normalize_supported_thinking_mode},
};
use garcon_interface::domain_error::DomainError;
use garcon_js::{OptionalNullable, json::Opaque};
use garcon_ledger::store::TranscriptReadSignal;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::{
    attachment_admission::{
        AttachmentSupportInput, CatalogCapabilities, assert_attachments_supported,
    },
    command_chat_projection::CommandChatProjection,
    command_ledger::{
        CommandLedgerChange, CommandLedgerDetail, CommandLedgerStatus, CommandTerminalStatus,
        ForkPreparationPhase, ForkPreparationState, LedgerAcceptInput, LedgerAcceptResult,
        PRE_SCHEDULE_FAILURE_ERROR_CODE, command_ledger_key,
    },
    command_support::{
        accepted_record, assert_content, assert_receipt_payload, require_message_id,
        require_request_id, validation,
    },
    fork_chat::{
        ForkChatInput, ForkChatService, ForkCleanupErrors, ForkCreationCleanupError, ForkedChat,
    },
    session_commands::{ScheduleAcceptedHttpRun, SessionCommands},
    session_types::{NativeForkCleanup, RunAgentTurnOptions},
    turn_identity::TurnCommandType,
    types::{
        DirectInputPreparation, DirectInputPreparationContext, DirectInputPreparationOperation,
        ExecutionOperationResult,
    },
};

#[cfg(test)]
mod tests;

pub struct ForkCommands {
    pub session: Rc<SessionCommands>,
    pub fork: Rc<ForkChatService>,
    pub projector: Rc<CommandChatProjection>,
}

struct ForkSelection {
    source_chat_id: ChatId,
    target_chat_id: ChatId,
    source: ChatRegistryEntry,
    up_to_ordinal: Option<u64>,
    allow_handoff_fork: bool,
}

impl ForkCommands {
    pub async fn fork_chat(
        self: &Rc<Self>,
        input: ForkChatCommandRequest,
        cancel: CancellationToken,
    ) -> ExecutionOperationResult<ForkChatResponse> {
        let keys = [input.source_chat_id.clone(), input.chat_id.clone()];
        let this = self.clone();
        self.session
            .support
            .with_chat_mutation_locks(&keys, move |_| async move {
                let signal = TranscriptReadSignal::new(&cancel);
                let ledger = &this.session.ledger;
                let ownership_pending = this.fork.ownership.has_pending(&input.chat_id);
                let key = match &input.client_request_id {
                    Some(request) => {
                        let request = LedgerAcceptInput {
                            command_type: "fork".into(),
                            chat_id: input.chat_id.to_string(),
                            client_request_id: require_request_id(request)?.into(),
                            payload: fork_chat_payload(&input),
                            turn_id: None,
                            entry_id: None,
                        };
                        let accepted = if ownership_pending {
                            ledger
                                .observe(&request)
                                .await?
                                .ok_or_else(DomainError::new_ownership_transfer_pending)?
                        } else {
                            ledger.accept(&request).await?
                        };
                        let (record, duplicate) = accepted_record(accepted)?;
                        if duplicate && record.status == CommandLedgerStatus::Finished {
                            return Ok(ForkChatResponse {
                                success: true,
                                chat: this.projector.require_chat(&input.chat_id).await?.0,
                            });
                        }
                        Some(record.key)
                    }
                    None => None,
                };
                if ownership_pending {
                    return Err(DomainError::new_ownership_transfer_pending().into());
                }
                let result = async {
                    let selection = this
                        .validate_fork(&input, false, None, Some(signal))
                        .await?;
                    selection.create(&this.fork, signal).await
                }
                .await;
                if let Some(key) = key {
                    match &result {
                        Ok(_) => {
                            ledger
                                .settle_terminal(&key, CommandTerminalStatus::Finished, [])
                                .await?;
                        }
                        Err(error) => {
                            ledger
                                .settle_terminal(
                                    &key,
                                    CommandTerminalStatus::Failed,
                                    [
                                        CommandLedgerChange::Detail(CommandLedgerDetail::Error(
                                            Some(error.to_string()),
                                        )),
                                        CommandLedgerChange::Detail(
                                            CommandLedgerDetail::ErrorCode(Some(
                                                PRE_SCHEDULE_FAILURE_ERROR_CODE.into(),
                                            )),
                                        ),
                                    ],
                                )
                                .await?;
                        }
                    }
                }
                result?;
                Ok(ForkChatResponse {
                    success: true,
                    chat: this.projector.require_chat(&input.chat_id).await?.0,
                })
            })
            .await
    }

    pub async fn submit_fork_run(
        self: &Rc<Self>,
        input: ForkRunCommandRequest,
    ) -> ExecutionOperationResult<ForkRunCommandResponse> {
        assert_content(&input.command, input.images.as_deref())?;
        let keys = [input.source_chat_id.clone(), input.chat_id.clone()];
        let this = self.clone();
        self.session
            .support
            .with_chat_mutation_locks(&keys, move |deadline| async move {
                this.submit_fork_run_locked(input, deadline).await
            })
            .await
    }

    async fn submit_fork_run_locked(
        &self,
        input: ForkRunCommandRequest,
        deadline: f64,
    ) -> ExecutionOperationResult<ForkRunCommandResponse> {
        let session = &self.session;
        let request = require_request_id(&input.client_request_id)?;
        let message = require_message_id(&input.client_message_id)?;
        let key = command_ledger_key("fork-run", &input.chat_id, request);
        let previous = session.ledger.get_record(&key).await;
        let ledger_input = LedgerAcceptInput {
            command_type: "fork-run".into(),
            chat_id: input.chat_id.to_string(),
            client_request_id: request.into(),
            payload: fork_run_payload(&input, message)?,
            turn_id: Some((session.new_id)()),
            entry_id: None,
        };
        let terminal_retry = previous.as_ref().is_some_and(|record| {
            record.status != CommandLedgerStatus::Accepted
                && !(record.status == CommandLedgerStatus::Failed
                    && record
                        .error_code()
                        .is_some_and(|code| code == PRE_SCHEDULE_FAILURE_ERROR_CODE))
        });
        let options = RunAgentTurnOptions {
            images: input.images,
            permission_mode: input.permission_mode,
            thinking_mode: input.thinking_mode,
            agent_settings: input.agent_settings,
            model: input.model,
            api_provider_id: input.routing.api_provider_id,
            model_endpoint_id: input.routing.model_endpoint_id,
            model_protocol: input.routing.model_protocol,
            command_type: Some(TurnCommandType::ForkRun),
            ..Default::default()
        };
        let mut preparation: Option<Rc<dyn DirectInputPreparation>> = None;
        if !terminal_retry {
            let prepared = previous
                .as_ref()
                .and_then(|record| record.fork_preparation());
            let already_created =
                prepared.is_some() && session.support.chats.has_chat(&input.chat_id);
            if !already_created && self.fork.ownership.has_pending(&input.chat_id) {
                return Err(DomainError::new_ownership_transfer_pending().into());
            }
            if let Some(record) = &previous
                && record.status == CommandLedgerStatus::Accepted
            {
                assert_receipt_payload(record, &ledger_input.payload)?;
            }
            let selection = self
                .validate_fork(
                    &ForkChatCommandRequest {
                        source_chat_id: input.source_chat_id.clone(),
                        chat_id: input.chat_id.clone(),
                        up_to_ordinal: None,
                        allow_handoff_fork: input.allow_handoff_fork,
                        transcript_view_id: None,
                        client_request_id: None,
                    },
                    already_created,
                    Some(&options),
                    None,
                )
                .await?;
            assert_agent_available(&session.directory, &selection.source)?;
            let target = already_created
                .then(|| session.support.chats.get_chat(&input.chat_id))
                .flatten();
            let chat = target.as_ref().unwrap_or(&selection.source);
            session.assert_execution_effort(chat, &options)?;
            let model = options.model_selection(chat);
            assert_attachments_supported(
                &CatalogCapabilities::new(session.directory.clone(), session.catalog.clone()),
                AttachmentSupportInput {
                    model: Some(model.model),
                    api_provider_id: model.api_provider_id,
                    model_endpoint_id: model.model_endpoint_id,
                    ..AttachmentSupportInput::from_chat(
                        chat,
                        options.images.as_deref().unwrap_or_default(),
                    )
                },
            )?;
            preparation = Some(Rc::new(ForkRunPreparation {
                fork: self.fork.clone(),
                ledger: session.ledger.clone(),
                command_key: key,
                selection,
                already_created,
                result: RefCell::default(),
                native_cleanup: RefCell::new(
                    prepared.and_then(|state| state.native_cleanup.as_option().cloned()),
                ),
            }));
        }
        let accepted = session.ledger.accept(&ledger_input).await?;
        if let LedgerAcceptResult::Duplicate { record } = &accepted
            && record.status != CommandLedgerStatus::Accepted
        {
            session.support.throw_recorded_execution_failure(record)?;
        }
        let accepted = session
            .schedule_accepted_http_run_locked(
                accepted,
                ScheduleAcceptedHttpRun {
                    content: input.command,
                    client_message_id: message.into(),
                    options,
                    user_message_presentation: None,
                    admission_deadline: Some(deadline),
                    preparation,
                    handoff: false,
                },
            )
            .await?;
        Ok(ForkRunCommandResponse {
            accepted,
            relationships: Default::default(),
            chat: self.projector.require_chat(&input.chat_id).await?.0,
        })
    }

    async fn validate_fork(
        &self,
        input: &ForkChatCommandRequest,
        allow_existing: bool,
        turn: Option<&RunAgentTurnOptions>,
        signal: Option<TranscriptReadSignal<'_>>,
    ) -> ExecutionOperationResult<ForkSelection> {
        validate_fork_point(input)?;
        let session = &self.session;
        let mut source = source_chat(session, &input.source_chat_id)?;
        let Some(integration) = session
            .directory
            .get(&source.agent_id, source.executor_id.as_deref())
        else {
            return Err(validation(
                ErrorCode::UNSUPPORTED_AGENT,
                format!("Fork unsupported for agent: {}", source.agent_id),
                422,
            )
            .into());
        };
        if let Some(thinking) = turn.and_then(|turn| turn.thinking_mode)
            && !is_thinking_mode_supported(
                thinking,
                &integration.descriptor.supported_thinking_modes,
            )
        {
            return Err(DomainError::new(
                ErrorCode::VALIDATION_FAILED,
                format!(
                    "Thinking mode {} is not supported by {}",
                    thinking.as_str(),
                    source.agent_id
                ),
                422,
                false,
            )
            .into());
        }
        if !allow_existing && session.support.chats.has_chat(&input.chat_id) {
            return Err(validation(
                ErrorCode::CHAT_ID_COLLISION,
                format!("Session already exists: {}", input.chat_id),
                409,
            )
            .into());
        }
        if let Some(turn) = turn {
            normalize_source_thinking(&session.directory, &mut source)?;
            let target = allow_existing
                .then(|| session.support.chats.get_chat(&input.chat_id))
                .flatten();
            session.assert_execution_effort(target.as_ref().unwrap_or(&source), turn)?;
        }
        let key = session
            .transcripts
            .capture_chat_key(&input.source_chat_id)?;
        let view = session.support.adoption.ensure(&key, signal).await?;
        if let Some(signal) = signal {
            signal.check()?;
        }
        let mut source = source_chat(session, &input.source_chat_id)?;
        if input
            .transcript_view_id
            .as_deref()
            .is_some_and(|expected| expected != view.view_id.as_str())
        {
            return Err(crate::command_validation_error::CommandValidationError::new(ErrorCode::STALE_TRANSCRIPT_VIEW,
                "The view changed since this fork point was chosen. Refetch and pick the message again.", 409, true).into());
        }
        normalize_source_thinking(&session.directory, &mut source)?;
        Ok(ForkSelection {
            source_chat_id: input.source_chat_id.clone(),
            target_chat_id: input.chat_id.clone(),
            source,
            up_to_ordinal: input.up_to_ordinal,
            allow_handoff_fork: input.allow_handoff_fork.unwrap_or(false),
        })
    }
}

pub(crate) fn assert_agent_available(
    directory: &garcon_remote_client::directory::AgentDirectory,
    source: &ChatRegistryEntry,
) -> ExecutionOperationResult<()> {
    if !directory
        .list(source.executor_id.as_deref())?
        .iter()
        .any(|integration| integration.descriptor.id == source.agent_id)
    {
        return Err(unsupported_agent(&source.agent_id).into());
    }
    Ok(())
}

pub(crate) fn normalize_source_thinking(
    directory: &garcon_remote_client::directory::AgentDirectory,
    source: &mut ChatRegistryEntry,
) -> ExecutionOperationResult<()> {
    let integration = directory
        .get(&source.agent_id, source.executor_id.as_deref())
        .ok_or_else(|| unsupported_agent(&source.agent_id))?;
    source.thinking_mode = normalize_supported_thinking_mode(
        &json!(source.thinking_mode),
        &integration.descriptor.supported_thinking_modes,
    );
    Ok(())
}

fn unsupported_agent(agent_id: &str) -> DomainError {
    DomainError::new(
        ErrorCode::UNSUPPORTED_AGENT,
        format!("Unsupported agent: {agent_id}"),
        422,
        false,
    )
}

pub(crate) fn source_chat(
    session: &SessionCommands,
    id: &ChatId,
) -> ExecutionOperationResult<ChatRegistryEntry> {
    session.support.chats.get_chat(id).ok_or_else(|| {
        validation(
            ErrorCode::SESSION_NOT_FOUND,
            "Source session not found",
            404,
        )
        .into()
    })
}

fn validate_fork_point(input: &ForkChatCommandRequest) -> ExecutionOperationResult<()> {
    let text = match (input.up_to_ordinal, input.transcript_view_id.as_ref()) {
        (Some(ordinal), _) if !(1..=9_007_199_254_740_991).contains(&ordinal) => {
            "upToOrdinal must be a positive safe integer"
        }
        (None, Some(_)) => "transcriptViewId requires upToOrdinal",
        (Some(_), None) => "upToOrdinal requires transcriptViewId",
        _ if input.source_chat_id == input.chat_id => "sourceChatId and chatId must differ",
        _ => return Ok(()),
    };
    Err(validation(ErrorCode::VALIDATION_FAILED, text, 400).into())
}

fn fork_chat_payload(input: &ForkChatCommandRequest) -> Opaque {
    let mut fields = serde_json::Map::new();
    fields.insert("sourceChatId".into(), json!(input.source_chat_id));
    fields.insert("chatId".into(), json!(input.chat_id));
    if let Some(ordinal) = input.up_to_ordinal {
        fields.insert("upToOrdinal".into(), json!(ordinal));
    }
    if let Some(view) = &input.transcript_view_id {
        fields.insert("transcriptViewId".into(), json!(view));
    }
    Value::Object(fields).into()
}

fn fork_run_payload(
    input: &ForkRunCommandRequest,
    message: &str,
) -> ExecutionOperationResult<Opaque> {
    let mut payload = json!({
        "sourceChatId": input.source_chat_id, "chatId": input.chat_id, "clientMessageId": message,
        "command": input.command,
    });
    if let (Some(payload), Value::Object(fields)) =
        (payload.as_object_mut(), serde_json::to_value(input)?)
    {
        payload.extend(fields.into_iter().filter(|(key, _)| {
            !matches!(
                key.as_str(),
                "clientRequestId"
                    | "clientMessageId"
                    | "sourceChatId"
                    | "chatId"
                    | "command"
                    | "allowHandoffFork"
            )
        }));
    }
    Ok(payload.into())
}

impl ForkSelection {
    async fn create(
        &self,
        fork: &ForkChatService,
        signal: TranscriptReadSignal<'_>,
    ) -> ExecutionOperationResult<ForkedChat> {
        fork.create(ForkChatInput {
            source: &self.source,
            source_chat_id: &self.source_chat_id,
            target_chat_id: &self.target_chat_id,
            signal,
            up_to_ordinal: self.up_to_ordinal,
            allow_handoff_fork: self.allow_handoff_fork,
        })
        .await
    }
}

struct ForkRunPreparation {
    fork: Rc<ForkChatService>,
    ledger: Rc<crate::command_ledger::CommandLedger>,
    command_key: String,
    selection: ForkSelection,
    already_created: bool,
    result: RefCell<Option<ForkedChat>>,
    native_cleanup: RefCell<Option<NativeForkCleanup>>,
}

impl ForkRunPreparation {
    async fn record(
        &self,
        phase: ForkPreparationPhase,
        cleanup: OptionalNullable<NativeForkCleanup>,
    ) -> ExecutionOperationResult<()> {
        self.ledger
            .update(
                &self.command_key,
                [CommandLedgerChange::Detail(
                    CommandLedgerDetail::ForkPreparation(Some(Box::new(ForkPreparationState {
                        phase,
                        source_chat_id: self.selection.source_chat_id.to_string(),
                        native_cleanup: cleanup,
                    }))),
                )],
            )
            .await?;
        Ok(())
    }
}

#[async_trait(?Send)]
impl DirectInputPreparation for ForkRunPreparation {
    fn operation(&self) -> DirectInputPreparationOperation {
        DirectInputPreparationOperation::ForkRun
    }

    async fn prepare(
        &self,
        input: DirectInputPreparationContext<'_>,
    ) -> ExecutionOperationResult<()> {
        if self.already_created {
            return Ok(());
        }
        self.record(ForkPreparationPhase::Creating, OptionalNullable::ABSENT)
            .await?;
        match self
            .selection
            .create(&self.fork, TranscriptReadSignal::new(input.signal))
            .await
        {
            Ok(result) => {
                let cleanup = OptionalNullable::from(result.native_cleanup.clone());
                self.result.replace(Some(result));
                self.record(ForkPreparationPhase::Created, cleanup).await?;
                Ok(())
            }
            Err(error) => {
                if let Some(error) = error.downcast_ref::<ForkCreationCleanupError>() {
                    let cleanup = error.native_cleanup.clone();
                    self.native_cleanup.replace(Some(cleanup.clone()));
                    self.record(
                        ForkPreparationPhase::Creating,
                        OptionalNullable::some(cleanup),
                    )
                    .await?;
                }
                Err(error)
            }
        }
    }

    async fn compensate(&self) -> ExecutionOperationResult<()> {
        let fork = self.result.take();
        if let Some(result) = fork {
            if let Err(error) = result.rollback().await {
                self.result.replace(Some(result));
                return Err(error);
            }
        } else {
            let local = self
                .fork
                .rollback_target(&self.selection.target_chat_id)
                .await;
            let cleanup = self.native_cleanup.borrow().clone();
            let native = if let Some(cleanup) = cleanup {
                self.fork.sessions.discard(&cleanup).await
            } else {
                Ok(())
            };
            ForkCleanupErrors::with_errors(
                format!("Failed to roll back fork {}", self.selection.target_chat_id),
                local.err().into_iter().chain(native.err()),
            )?;
        }
        self.native_cleanup.replace(None);
        Ok(())
    }
}
