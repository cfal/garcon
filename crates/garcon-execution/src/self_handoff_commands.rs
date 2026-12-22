use std::{cell::Cell, future::Future, rc::Rc};

use async_trait::async_trait;
use garcon_base::log::{Logger, create_logger};
use garcon_chats::{
    agent_ownership_journal::AgentOwnershipJournal,
    metadata_store::MetadataIndex,
    preambles::boundary::{LifecyclePreambleBoundaryKind, create_preamble_boundary_binding},
    registry_contracts::ChatRegistryEntry,
    store::{ChatRegistry, ChatRemovalReason, NewChatRegistryEntry},
};
use garcon_contract::{
    chat_command_contracts::ForkRunCommandResponse,
    chat_id::ChatId,
    chat_parentage::{ChatLineage, ChatLineageKind},
    error_codes::ErrorCode,
    self_handoff_contracts::SelfHandoffRunCommandRequest,
};
use garcon_interface::domain_error::DomainError;
use garcon_js::{OptionalNullable, json::Opaque};
use garcon_ledger::store::{TranscriptLedgerStore, TranscriptReadSignal, TranscriptWatermark};
use garcon_stores::settings::SettingsStore;
use serde_json::json;
use uuid::Uuid;

use crate::{
    agent_handoff_service::{AgentHandoffService, ContinuationLedgers},
    attachment_admission::{
        AttachmentSupportInput, CatalogCapabilities, assert_attachments_supported,
    },
    command_chat_projection::CommandChatProjection,
    command_ledger::{
        CommandLedgerStatus, LedgerAcceptInput, PRE_SCHEDULE_FAILURE_ERROR_CODE, command_ledger_key,
    },
    command_support::{
        assert_content, assert_receipt_payload, require_message_id, require_request_id, validation,
    },
    fork_chat::inherit_chat_presentation,
    fork_commands::{assert_agent_available, normalize_source_thinking, source_chat},
    session_commands::{ScheduleAcceptedHttpRun, SessionCommands},
    session_types::RunAgentTurnOptions,
    turn_identity::TurnCommandType,
    types::{
        DirectInputPreparation, DirectInputPreparationContext, DirectInputPreparationOperation,
        ExecutionOperationResult,
    },
};
use garcon_remote_client::directory::AgentDirectory;

pub struct SelfHandoffCommands {
    pub session: Rc<SessionCommands>,
    pub handoffs: Rc<AgentHandoffService>,
    pub ownership: Rc<AgentOwnershipJournal>,
    pub settings: Rc<SettingsStore>,
    pub metadata: Rc<MetadataIndex>,
    pub projector: Rc<CommandChatProjection>,
    pub new_ownership_epoch: Option<Rc<dyn Fn() -> String>>,
}

impl SelfHandoffCommands {
    pub async fn submit(
        self: &Rc<Self>,
        input: SelfHandoffRunCommandRequest,
    ) -> ExecutionOperationResult<ForkRunCommandResponse> {
        assert_content(&input.command, input.images.as_deref())?;
        if input.source_chat_id == input.chat_id {
            return Err(validation(
                ErrorCode::VALIDATION_FAILED,
                "sourceChatId and chatId must differ",
                400,
            )
            .into());
        }
        let keys = [input.source_chat_id.clone(), input.chat_id.clone()];
        let this = self.clone();
        self.session
            .support
            .with_chat_mutation_locks(&keys, move |deadline| async move {
                this.submit_locked(input, deadline).await
            })
            .await
    }

    async fn submit_locked(
        &self,
        input: SelfHandoffRunCommandRequest,
        deadline: f64,
    ) -> ExecutionOperationResult<ForkRunCommandResponse> {
        let session = &self.session;
        let chat = &input.chat_id;
        let client_request = require_request_id(&input.client_request_id)?;
        let client_message = require_message_id(&input.client_message_id)?;
        let turn = (session.new_id)();
        let prior = session
            .ledger
            .get_record(&command_ledger_key("fork-run", chat, client_request))
            .await;
        let retrying_failure = prior.as_ref().is_some_and(|record| {
            record.status == CommandLedgerStatus::Failed
                && record
                    .error_code()
                    .is_some_and(|code| code == PRE_SCHEDULE_FAILURE_ERROR_CODE)
        });
        if let Some(record) = &prior
            && record.status != CommandLedgerStatus::Accepted
            && !retrying_failure
        {
            session.support.throw_recorded_execution_failure(record)?;
        }
        let target_exists = session.support.chats.has_chat(chat);
        if !target_exists && self.ownership.has_pending(chat) {
            return Err(DomainError::new_ownership_transfer_pending().into());
        }
        if target_exists && (prior.is_none() || retrying_failure) {
            return Err(validation(
                ErrorCode::CHAT_ID_COLLISION,
                format!("Session already exists: {chat}"),
                409,
            )
            .into());
        }
        let mut payload = json!({
            "sourceChatId": input.source_chat_id, "chatId": chat,
            "command": input.command, "clientMessageId": client_message,
        });
        if let Some(images) = &input.images {
            payload["images"] = serde_json::to_value(images)?;
        }
        let payload = Opaque::from_value(payload);
        if let Some(record) = &prior
            && record.status == CommandLedgerStatus::Accepted
        {
            assert_receipt_payload(record, &payload)?;
        }
        let seed = if target_exists {
            if prior
                .as_ref()
                .is_some_and(|record| record.status == CommandLedgerStatus::Accepted)
                && let Some(target) = session.support.chats.get_chat(chat)
            {
                session.assert_execution_effort(&target, &RunAgentTurnOptions::default())?;
            }
            None
        } else {
            let mut source = source_chat(session, &input.source_chat_id)?;
            if session.queue.owns_execution(&input.source_chat_id) {
                return Err(
                    crate::command_validation_error::CommandValidationError::new(
                        ErrorCode::SESSION_BUSY,
                        "Cannot hand off a chat while it is running",
                        409,
                        true,
                    )
                    .into(),
                );
            }
            assert_agent_available(&session.directory, &source)?;
            if retrying_failure
                || prior
                    .as_ref()
                    .is_none_or(|record| record.status == CommandLedgerStatus::Accepted)
            {
                normalize_source_thinking(&session.directory, &mut source)?;
                session.assert_execution_effort(&source, &RunAgentTurnOptions::default())?;
            }
            assert_attachments_supported(
                &CatalogCapabilities::new(session.directory.clone(), session.catalog.clone()),
                AttachmentSupportInput::from_chat(
                    &source,
                    input.images.as_deref().unwrap_or_default(),
                ),
            )?;
            session
                .support
                .current_transcript_view(&input.source_chat_id)
                .await?;
            let ledgers = self
                .handoffs
                .reserve_continuation_ledgers(&input.source_chat_id, chat)
                .await?;
            Some(ContinuationSeed {
                entry: source,
                ledgers,
            })
        };
        let preparation = Rc::new(ContinuationPreparation {
            handoffs: self.handoffs.clone(),
            ownership: self.ownership.clone(),
            registry: session.support.chats.clone(),
            settings: self.settings.clone(),
            metadata: self.metadata.clone(),
            directory: session.directory.clone(),
            seed,
            source_chat: input.source_chat_id.clone(),
            chat: chat.clone(),
            transcripts: session.transcripts.clone(),
            new_ownership_epoch: self.new_ownership_epoch.clone(),
            registered: Cell::new(false),
        });
        let record = session
            .ledger
            .accept(&LedgerAcceptInput {
                command_type: "fork-run".into(),
                chat_id: chat.to_string(),
                client_request_id: client_request.into(),
                payload,
                turn_id: Some(turn),
                entry_id: None,
            })
            .await?;
        let accepted = session
            .schedule_accepted_http_run_locked(
                record,
                ScheduleAcceptedHttpRun {
                    content: input.command,
                    client_message_id: client_message.into(),
                    options: RunAgentTurnOptions {
                        images: input.images,
                        command_type: Some(TurnCommandType::ForkRun),
                        ..Default::default()
                    },
                    user_message_presentation: None,
                    admission_deadline: Some(deadline),
                    preparation: Some(preparation),
                    handoff: false,
                },
            )
            .await?;
        Ok(ForkRunCommandResponse {
            accepted,
            relationships: Default::default(),
            chat: self.projector.require_chat(chat).await?.0,
        })
    }
}

struct ContinuationSeed {
    entry: ChatRegistryEntry,
    ledgers: ContinuationLedgers,
}

struct ContinuationPreparation {
    handoffs: Rc<AgentHandoffService>,
    ownership: Rc<AgentOwnershipJournal>,
    registry: Rc<ChatRegistry>,
    settings: Rc<SettingsStore>,
    metadata: Rc<MetadataIndex>,
    directory: Rc<AgentDirectory>,
    seed: Option<ContinuationSeed>,
    source_chat: ChatId,
    chat: ChatId,
    transcripts: Rc<TranscriptLedgerStore>,
    new_ownership_epoch: Option<Rc<dyn Fn() -> String>>,
    registered: Cell<bool>,
}

#[async_trait(?Send)]
impl DirectInputPreparation for ContinuationPreparation {
    fn operation(&self) -> DirectInputPreparationOperation {
        DirectInputPreparationOperation::ForkRun
    }

    async fn prepare(
        &self,
        context: DirectInputPreparationContext<'_>,
    ) -> ExecutionOperationResult<crate::types::DirectInputPreparationOutcome> {
        let Some(seed) = &self.seed else {
            return Ok(Default::default());
        };
        let mut entry = seed.entry.clone();
        let signal = TranscriptReadSignal::new(context.signal);
        signal.check()?;
        let (watermark, seeded_view) = self
            .handoffs
            .seed_continuation_ledger(&self.source_chat, &self.chat, &seed.ledgers, Some(signal))
            .await?;
        let result = async {
            let key = seed.ledgers.target.key();
            let target_pin = self
                .transcripts
                .probe_existing_pinned(key)
                .await?
                .ok_or("Seeded continuation target is no longer available")?;
            signal.check()?;
            let epoch = self
                .new_ownership_epoch
                .as_ref()
                .map_or_else(|| Uuid::new_v4().to_string(), |new| new());
            normalize_source_thinking(&self.directory, &mut entry)?;
            if self
                .transcripts
                .current_view_for_pin(key, &target_pin)?
                .is_none_or(|view| view.view_id != seeded_view)
            {
                return Err("Seeded continuation target changed before registration".into());
            }
            if self.transcripts.register_chat_key(&self.chat)? != *key {
                return Err("Continuation registration did not promote the seeded ledger".into());
            }
            drop(target_pin);
            let added = self.registry.add_chat(NewChatRegistryEntry {
                id: self.chat.clone(),
                entry: continuation_entry(entry, epoch, self.source_chat.clone(), watermark),
            })?;
            if !added {
                return Err(validation(
                    ErrorCode::CHAT_ID_COLLISION,
                    format!("Session already exists: {}", self.chat),
                    409,
                )
                .into());
            }
            if let Err(error) = self.registry.flush().await {
                self.registry
                    .remove_chat(&self.chat, ChatRemovalReason::StartCompensation)?;
                self.registry.flush().await?;
                return Err(error.into());
            }
            self.registered.set(true);
            self.settings.ensure_in_normal(&self.chat).await?;
            inherit_chat_presentation(
                &self.registry,
                &self.settings,
                &self.metadata,
                &self.chat,
                &self.source_chat,
            )
            .await
        }
        .await;
        if result.is_err() && !self.registered.get() {
            self.handoffs
                .discard_continuation_ledger(&self.chat, &seed.ledgers)
                .await;
        }
        result.map(|()| Default::default())
    }

    async fn compensate(&self) -> ExecutionOperationResult<()> {
        if self.registered.replace(false) {
            compensate_continuation(
                &self.chat,
                self.ownership.delete(&self.chat),
                async || {
                    Ok(self
                        .settings
                        .remove_from_all_order_lists(&self.chat)
                        .await?)
                },
                async || Ok(self.settings.remove_session_name(&self.chat).await?),
            )
            .await;
        }
        Ok(())
    }
}

fn continuation_entry(
    mut entry: ChatRegistryEntry,
    epoch: String,
    source_chat_id: ChatId,
    watermark: TranscriptWatermark,
) -> ChatRegistryEntry {
    let boundary =
        create_preamble_boundary_binding(LifecyclePreambleBoundaryKind::Continuation, epoch);
    entry.agent_session_id = None;
    entry.native_session = None;
    entry.native_seed_receipt = None;
    entry.agent_ownership_epoch = boundary.agent_ownership_epoch;
    entry.pending_preamble_boundary = Some(boundary.pending_preamble_boundary);
    entry.carry_over_segments.clear();
    entry.carry_over_migration_quarantine = None;
    entry.preamble_selection.revision = 0;
    entry.parent_chat_id = None;
    entry.script_launch = None;
    entry.last_read_at = OptionalNullable::ABSENT;
    entry.lineage = Some(ChatLineage {
        source_chat_id,
        kind: ChatLineageKind::Handoff,
        transcript_view_id: watermark.view_id.as_str().into(),
        ordinal: watermark.ordinal,
    });
    entry
}

async fn compensate_continuation(
    chat: &ChatId,
    delete: impl Future<Output = ExecutionOperationResult<()>>,
    remove_placement: impl AsyncFnOnce() -> ExecutionOperationResult<()>,
    remove_name: impl AsyncFnOnce() -> ExecutionOperationResult<()>,
) {
    if best_effort(chat, "deleteChat", delete).await {
        best_effort(chat, "removeFromOrderLists", remove_placement()).await;
        best_effort(chat, "removeSessionName", remove_name()).await;
    }
}

async fn best_effort(
    chat: &ChatId,
    step: &str,
    work: impl Future<Output = ExecutionOperationResult<()>>,
) -> bool {
    match work.await {
        Ok(()) => true,
        Err(error) => {
            create_logger("commands:self-handoff").warn(&format!(
                "Failed to roll back continuation chat {chat} at {step}: {error}",
            ));
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use garcon_contract::{chat_id::parse_chat_id, preambles::ChatPreambleSelection};
    use garcon_ledger::contracts::transcript_view_id;

    use super::*;

    #[tokio::test]
    async fn finishes_clearing_the_name_after_the_placement_removal_fails() {
        let effects = std::cell::RefCell::new(Vec::new());
        compensate_continuation(
            &ChatId::parse_str("1111111111111112").unwrap(),
            async {
                effects.borrow_mut().push("delete");
                Ok(())
            },
            async || {
                effects.borrow_mut().push("remove placement");
                Err("Synthetic order list write failure".into())
            },
            async || {
                effects.borrow_mut().push("remove name");
                Ok(())
            },
        )
        .await;
        assert_eq!(
            effects.into_inner(),
            ["delete", "remove placement", "remove name"]
        );
    }

    #[test]
    fn continuation_preserves_script_limits_without_source_read_timestamp() {
        let source_chat_id = parse_chat_id(&json!("1000000000000001")).unwrap();
        let mut source = NewChatRegistryEntry::new(
            source_chat_id.clone(),
            "test".into(),
            "model".into(),
            "/fixture".into(),
            ChatPreambleSelection {
                revision: 0,
                ordered_preamble_ids: vec![],
            },
        )
        .entry;
        source.last_read_at = OptionalNullable::some("2026-11-28T09:00:00.000Z".into());
        source.chat_script_permissions =
            garcon_contract::script_permissions::ScriptPermissions::OFF;
        let continuation = continuation_entry(
            source,
            "target-epoch".into(),
            source_chat_id,
            TranscriptWatermark {
                view_id: transcript_view_id("source-view").unwrap(),
                ordinal: 1,
            },
        );
        assert!(continuation.last_read_at.is_absent());
        assert_eq!(
            continuation.chat_script_permissions,
            garcon_contract::script_permissions::ScriptPermissions::OFF
        );
        assert_eq!(
            continuation.script_permissions,
            garcon_contract::script_permissions::ScriptPermissions::default()
        );
    }
}
