use std::{collections::HashSet, error::Error, rc::Rc};

use async_trait::async_trait;
use garcon_base::{errors::NamedError, keyed_lock::KeyedLock};
use garcon_chats::{
    registry_contracts::ChatRegistryEntry,
    store::{ChatRegistry, ChatRegistryPatch},
};
use garcon_contract::{
    agent_execution::{AgentAttachment, AgentAttachmentKind},
    chat_message_coercion::ChatContentMode,
    chat_types::UserMessage,
    error_codes::ErrorCode,
    input_format::{InputFormat, literal_input_format},
    preambles::{PendingPreambleBoundary, Preamble, same_preamble_boundary},
    script_permissions::ScriptTurnProfile,
    ws_requests::AgentCommandImage,
};
use garcon_interface::domain_error::DomainError;
use garcon_js::{is_safe_integer, trim_start};
use garcon_ledger::{
    contracts::{LedgerRowData, LedgerUserInputDetail, TranscriptViewId, transcript_view_id},
    errors::LedgerError,
    service::{AppendInput, TranscriptLedgerService},
    store::TranscriptLedgerStore,
    view_reader::TranscriptViewAdoption,
};

use crate::{
    accepted_input_transcript::{
        AcceptedInputTranscriptPort, AcceptedInputTranscriptResult, IdentifiedUserInput,
        QueuedInputTranscriptResult,
    },
    agent_registry::AgentRegistry,
    runtime_router::session_lifecycle::OwnershipTransferPending,
    types::{ExecutionOperationResult, UserInputAdmissionOptions, UserInputCommandType},
};
use garcon_remote_client::directory::AgentDirectory;

pub trait InputPreambleSelection {
    fn resolve(&self, session: &ChatRegistryEntry) -> Vec<Preamble>;
    fn resolve_for_input(
        &self,
        _chat_id: &str,
        session: &ChatRegistryEntry,
        _script_guidance: bool,
    ) -> Vec<Preamble> {
        self.resolve(session)
    }
    fn assert_composition(
        &self,
        chat_id: &str,
        eligible: &[Preamble],
    ) -> ExecutionOperationResult<()>;
}

pub struct RegisteredInputTranscript {
    pub chats: Rc<ChatRegistry>,
    pub directory: Rc<AgentDirectory>,
    pub registry: Rc<AgentRegistry>,
    pub ownership_pending: Rc<OwnershipTransferPending>,
    pub service: Rc<TranscriptLedgerService>,
    pub store: Rc<TranscriptLedgerStore>,
    pub adoption: Rc<dyn TranscriptViewAdoption>,
    pub preambles: Rc<dyn InputPreambleSelection>,
    pub selection_admission_lock: Rc<KeyedLock>,
}

#[async_trait(?Send)]
impl AcceptedInputTranscriptPort for RegisteredInputTranscript {
    async fn has_matching_input(
        &self,
        chat_id: &str,
        message: &UserMessage,
        options: &UserInputAdmissionOptions,
    ) -> ExecutionOperationResult<bool> {
        if !self.chats.has_chat(chat_id) {
            return Ok(false);
        }
        let key = self.service.capture_chat_key(chat_id)?;
        let Some(_pin) = self.service.probe_existing_pinned(&key).await? else {
            return Ok(false);
        };
        let Some(current) = self.store.existing_current_view(chat_id)? else {
            return Ok(false);
        };
        let view = input_view(options, current.view_id)?;
        self.service
            .has_matching_input_submission(chat_id, &view, &input_detail(message.clone(), options))
            .map_err(map_input_submission_error)
    }

    async fn admit_input(
        &self,
        chat_id: &str,
        message: UserMessage,
        identified: IdentifiedUserInput<'_>,
    ) -> ExecutionOperationResult<AcceptedInputTranscriptResult> {
        self.selection_admission_lock
            .run_exclusive(
                &format!("chat:{chat_id}"),
                || async {
                    self.require_chat(chat_id)?;
                    let key = self.service.capture_chat_key(chat_id)?;
                    let view = self.adoption.ensure(&key, None).await?;
                    let _pin = self.service.ensure_open_pinned(&key).await?;
                    if let Some(guard) = &identified.options.run_dispatch_fence {
                        guard.check()?;
                    }
                    if let Some(guard) = &identified.options.fork_dispatch_fence {
                        guard.check()?;
                    }
                    if let Some(guard) = &identified.options.workflow_control_guard {
                        guard.check()?;
                    }
                    if let Some(guard) = &identified.options.cli_authority {
                        (guard.0)()?;
                    }
                    self.validate(chat_id, identified.options)?;
                    self.commit(chat_id, message, identified.options, view.view_id, false)
                        .map(|result| AcceptedInputTranscriptResult {
                            inserted: result.inserted,
                        })
                },
                None,
            )
            .await?
    }

    fn admit_queued_input(
        &self,
        chat_id: &str,
        message: UserMessage,
        identified: IdentifiedUserInput<'_>,
    ) -> ExecutionOperationResult<AcceptedInputTranscriptResult> {
        self.admit_queued_input_with_view(chat_id, message, identified)
            .map(|result| AcceptedInputTranscriptResult {
                inserted: result.inserted,
            })
    }

    fn admit_queued_input_with_view(
        &self,
        chat_id: &str,
        message: UserMessage,
        identified: IdentifiedUserInput<'_>,
    ) -> ExecutionOperationResult<QueuedInputTranscriptResult> {
        self.require_chat(chat_id)?;
        self.validate(chat_id, identified.options)?;
        let view = self
            .store
            .current_view(chat_id)?
            .ok_or_else(|| format!("Transcript view is not initialized for {chat_id}"))?;
        self.commit(chat_id, message, identified.options, view.view_id, true)
    }

    async fn restore_preamble_boundary(
        &self,
        chat_id: &str,
        client_message_id: &str,
    ) -> ExecutionOperationResult<()> {
        self.selection_admission_lock
            .run_exclusive(
                &format!("chat:{chat_id}"),
                || async {
                    let key = self.service.capture_chat_key(chat_id)?;
                    let _pin = self.service.ensure_open_pinned(&key).await?;
                    let Some(view) = self.store.current_view(chat_id)? else {
                        return Ok(());
                    };
                    let input = self.store.find_submission_row(
                        chat_id,
                        &view.view_id,
                        client_message_id,
                    )?;
                    if !input.is_some_and(|row| {
                        matches!(row.data, LedgerRowData::UserInput { detail }
                            if detail.preamble_prefix_receipt.is_some())
                    }) {
                        return Ok(());
                    }
                    let mut session = self.require_chat(chat_id)?;
                    let selection = &mut session.preamble_selection;
                    selection.revision =
                        crate::preamble_selection::next_preamble_revision(selection.revision)?;
                    let boundary = PendingPreambleBoundary::SelectionChange {
                        ownership_epoch: session.agent_ownership_epoch,
                        selection_revision: selection.revision,
                    };
                    let update = self
                        .chats
                        .update_chat_phased(
                            chat_id,
                            ChatRegistryPatch {
                                preamble_selection: Some(session.preamble_selection),
                                pending_preamble_boundary: Some(Some(boundary)),
                                ..Default::default()
                            },
                        )
                        .await?
                        .ok_or_else(|| format!("Session not initialized: {chat_id}"))?;
                    if update.durability == garcon_chats::store::RegistryDurability::Unknown {
                        return Err("Preamble boundary durability could not be confirmed".into());
                    }
                    Ok(())
                },
                None,
            )
            .await?
    }

    fn discard_prepared_input(
        &self,
        chat_id: &str,
        client_message_id: Option<&str>,
    ) -> ExecutionOperationResult<()> {
        self.service
            .discard_prepared_input(chat_id, client_message_id);
        Ok(())
    }
}

impl RegisteredInputTranscript {
    fn require_chat(&self, chat_id: &str) -> ExecutionOperationResult<ChatRegistryEntry> {
        self.chats
            .get_chat(chat_id)
            .ok_or_else(|| format!("Session not initialized: {chat_id}").into())
    }

    fn validate(
        &self,
        chat_id: &str,
        options: &UserInputAdmissionOptions,
    ) -> ExecutionOperationResult<()> {
        if (self.ownership_pending)(chat_id) {
            return Err(DomainError::new_ownership_transfer_pending().into());
        }
        match options.command_type {
            Some(UserInputCommandType::AgentCompact) => {
                return Err(type_error("Compaction does not admit a transcript input"));
            }
            Some(UserInputCommandType::Steer) => {
                if self
                    .registry
                    .events()
                    .get_active_turn(chat_id)
                    .and_then(|turn| turn.turn_id)
                    .is_none_or(|id| id.is_empty())
                {
                    return Err("Cannot admit a steer without an active turn".into());
                }
                return Ok(());
            }
            _ => {}
        }
        if options.turn_id.as_deref().is_none_or(str::is_empty) {
            return Err(type_error("Accepted input is missing a turn ID"));
        }
        Ok(())
    }

    fn normalize(
        &self,
        session: &ChatRegistryEntry,
        mut message: UserMessage,
        model: Option<&str>,
    ) -> ExecutionOperationResult<UserMessage> {
        let executor = session.executor_id.as_deref();
        let integration = match self.directory.get(&session.agent_id, executor) {
            Some(integration) => integration,
            None => self.directory.require(&session.agent_id, executor)?,
        };
        if let Some(literal) = integration.literal_execution.as_ref() {
            let format = literal_input_format(
                &literal.input_format_by_model,
                model.unwrap_or(&session.model),
            );
            let metadata = message.metadata.get_or_insert_default();
            metadata.content_mode = Some(ChatContentMode::Literal);
            metadata.content_format = match format.as_str() {
                Some("plain") => Some(InputFormat::Plain),
                Some("markdown") => Some(InputFormat::Markdown),
                _ => return Err(type_error("Invalid literal input format")),
            };
        } else if let Some(metadata) = message.metadata.as_mut() {
            metadata.content_mode = None;
            metadata.content_format = None;
        }
        Ok(message)
    }

    fn commit(
        &self,
        chat_id: &str,
        message: UserMessage,
        options: &UserInputAdmissionOptions,
        current_view: TranscriptViewId,
        queued: bool,
    ) -> ExecutionOperationResult<QueuedInputTranscriptResult> {
        if let Some(guard) = &options.script_control_guard {
            guard.check()?;
        }
        let session = self.require_chat(chat_id)?;
        let message = self.normalize(&session, message, options.model.as_deref())?;
        let literal = message
            .metadata
            .as_ref()
            .is_some_and(|metadata| metadata.content_mode == Some(ChatContentMode::Literal));
        let steer = options.command_type == Some(UserInputCommandType::Steer);
        let pending = if literal
            || (steer
                && (options.script_profile != ScriptTurnProfile::Interactive
                    || options.question_reply.is_some()))
        {
            None
        } else {
            session.pending_preamble_boundary.as_ref()
        };
        let already_consumed = pending
            .map(|boundary| self.service.has_preamble_boundary_proof(chat_id, boundary))
            .transpose()?
            .unwrap_or(false);
        let boundary = pending.filter(|_| !already_consumed);
        let view = input_view(options, current_view)?;
        let detail = input_detail(message, options);
        let duplicate = pending.is_some()
            && self
                .service
                .has_matching_input_submission(chat_id, &view, &detail)
                .map_err(map_input_submission_error)?;
        let preambles = if !duplicate && boundary.is_some() {
            let mut eligible =
                self.preambles
                    .resolve_for_input(chat_id, &session, options.script_guidance());
            if !eligible.is_empty() && trim_start(&detail.message.content).starts_with('/') {
                return Err(DomainError::new(ErrorCode::PREAMBLE_SLASH_COMMAND_BLOCKED, "Matching preambles haven\u{2019}t been sent yet. Start with a regular message before using provider slash commands.", 422, false).into());
            }
            garcon_stores::preambles::selection::fill_prompt_variables(
                &mut eligible,
                &session.project_path,
            )?;
            self.preambles.assert_composition(chat_id, &eligible)?;
            eligible
        } else {
            Vec::new()
        };
        self.registry
            .settings_recovery()
            .assert_dispatch_current(chat_id, &self.chats)?;
        if duplicate {
            if let Some(consumed) = pending.filter(|_| already_consumed) {
                self.clear_proven(chat_id, consumed)?;
            }
            return Ok(AcceptedInputTranscriptResult { inserted: false }.into());
        }
        let exclusions = excluded_ordinals(options);
        let input = AppendInput {
            view_id: &view,
            detail: &detail,
            excluded_ordinals: exclusions.as_ref(),
            preamble_boundary: boundary,
            preambles: &preambles,
        };
        let composition = if queued {
            self.service.append_queued_input_and_compose(chat_id, input)
        } else {
            self.service.append_input_and_compose(chat_id, input)
        }
        .map_err(map_input_submission_error)?;
        if let Some(consumed) = pending.filter(|_| already_consumed || composition.inserted) {
            self.clear_proven(chat_id, consumed)?;
        }
        Ok(QueuedInputTranscriptResult {
            inserted: composition.inserted,
            view: composition.inserted.then_some(view),
        })
    }

    fn clear_proven(
        &self,
        chat_id: &str,
        boundary: &PendingPreambleBoundary,
    ) -> ExecutionOperationResult<()> {
        if self
            .chats
            .get_chat(chat_id)
            .and_then(|entry| entry.pending_preamble_boundary)
            .is_some_and(|current| same_preamble_boundary(&current, boundary))
        {
            self.chats.update_chat(
                chat_id,
                ChatRegistryPatch {
                    pending_preamble_boundary: Some(None),
                    ..Default::default()
                },
            )?;
        }
        Ok(())
    }
}

fn input_view(
    options: &UserInputAdmissionOptions,
    fallback: TranscriptViewId,
) -> ExecutionOperationResult<TranscriptViewId> {
    match options
        .transcript_view_id
        .as_deref()
        .filter(|view| !view.is_empty())
    {
        Some(view) => Ok(transcript_view_id(view)?),
        None => Ok(fallback),
    }
}

fn input_detail(
    message: UserMessage,
    options: &UserInputAdmissionOptions,
) -> LedgerUserInputDetail {
    LedgerUserInputDetail {
        client_message_id: options.client_message_id.clone(),
        message,
        attachments: input_attachments(options.images.as_deref()),
        steer: options.command_type == Some(UserInputCommandType::Steer),
        preamble_boundary: None,
        preamble_prefix_receipt: None,
    }
}

pub(crate) fn input_attachments(images: Option<&[AgentCommandImage]>) -> Vec<AgentAttachment> {
    images
        .unwrap_or_default()
        .iter()
        .map(|image| AgentAttachment {
            kind: AgentAttachmentKind::Image,
            data: image.data.clone(),
            name: image.name.clone(),
            mime_type: image
                .mime_type
                .clone()
                .unwrap_or_else(|| "application/octet-stream".into()),
        })
        .collect()
}

fn excluded_ordinals(options: &UserInputAdmissionOptions) -> Option<HashSet<u64>> {
    options
        .excluded_resend_ordinals
        .as_deref()
        .filter(|ordinals| !ordinals.is_empty())
        .map(|ordinals| {
            ordinals
                .iter()
                .filter_map(|ordinal| {
                    (is_safe_integer(ordinal.0) && ordinal.0 >= 0.0).then_some(ordinal.0 as u64)
                })
                .collect()
        })
}

fn map_input_submission_error(error: Box<dyn Error>) -> Box<dyn Error> {
    let code = match error.downcast_ref::<LedgerError>() {
        Some(LedgerError::StaleView { .. }) => ErrorCode::STALE_TRANSCRIPT_VIEW,
        Some(LedgerError::SubmissionConflict { .. }) => ErrorCode::IDEMPOTENCY_CONFLICT,
        _ => return error,
    };
    Box::new(DomainError::new(code, error.to_string(), 409, false).with_cause(error))
}

fn type_error(message: &str) -> Box<dyn Error> {
    Box::new(NamedError {
        name: "TypeError".into(),
        message: message.into(),
        code: None,
    })
}
