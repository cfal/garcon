use std::{error::Error, rc::Rc};

use futures::{TryStreamExt, future::LocalBoxFuture};
use garcon_base::{
    detached_failures::DetachedFailures,
    event_loop::EventLoopSteps,
    keyed_lock::KeyedLock,
    panic_containment::{PanicReport, contain_future},
};
use garcon_contract::{
    error_codes::ErrorCode,
    preambles::PendingPreambleBoundary,
    ws_events::{ChatReloadPhase, ChatReloadProgress},
};
use garcon_interface::{
    domain_error::DomainError, native_history::AgentHistoryImport,
    producer::AgentEstablishedSession, services::AgentSettings, transcript::AgentChatReference,
};
use garcon_js::clock::{Clock, SystemClock, to_iso_string};
use tokio_util::sync::CancellationToken;

use crate::{
    adoption::RegisteredTranscriptChat,
    clear::OwnershipTransferPending,
    contracts::{LedgerRowData, LedgerRowDraft, TranscriptView, TranscriptViewId},
    errors::LedgerError,
    native_history_seed::{NativeHistorySeedInput, import_native_history_drafts},
    preamble_history::{
        PreambleHistoryCollector, PreambleHistoryEvidence, retained_preamble_history_metadata,
    },
    projection::FrozenConversationDrafts,
    service::TranscriptLedgerService,
    sqlite_operations::LedgerResult,
    store::{LedgerKey, StageViewInput, TranscriptLedgerStore, TranscriptReadSignal},
    view_mutation::{ReopenProducer, TranscriptMutationExecution, settle_owned_mutation},
    view_reader::TranscriptViewAdoption,
};

pub struct ReloadChatEntry {
    pub transcript: RegisteredTranscriptChat,
    pub pending_preamble_boundary: Option<PendingPreambleBoundary>,
}

pub trait TranscriptReloadRegistry {
    fn get_chat(&self, chat_id: &str) -> Option<ReloadChatEntry>;
    fn clear_pending_preamble_boundary(
        &self,
        chat_id: &str,
    ) -> LedgerResult<Option<ReloadChatEntry>>;
    fn flush(&self) -> LocalBoxFuture<'_, LedgerResult<()>>;
}

pub struct NativeHistoryIntegration {
    pub agent_id: String,
    pub settings: Rc<dyn AgentSettings>,
    pub native_history_import: Option<Rc<dyn AgentHistoryImport>>,
}

pub trait TranscriptReloadIntegrations {
    fn require(
        &self,
        agent_id: &str,
        executor_id: Option<&str>,
    ) -> LedgerResult<NativeHistoryIntegration>;
}

pub(crate) type ReloadProgress = dyn Fn(ChatReloadProgress) -> LedgerResult<()>;
pub(crate) type ReloadCutover = dyn FnOnce(&TranscriptView);

pub struct TranscriptReloadServiceOptions {
    pub ledger: Rc<TranscriptLedgerService>,
    pub adoption: Rc<dyn TranscriptViewAdoption>,
    pub registry: Rc<dyn TranscriptReloadRegistry>,
    pub ownership_transfer_pending: Rc<OwnershipTransferPending>,
    pub integrations: Rc<dyn TranscriptReloadIntegrations>,
    pub execution: Rc<dyn TranscriptMutationExecution>,
    pub reopen_producer: Rc<ReopenProducer>,
    pub chat_mutation_lock: Rc<KeyedLock>,
    pub detached_failures: Rc<DetachedFailures>,
    pub clock: Option<Rc<dyn Clock>>,
}

#[derive(Default)]
pub struct TranscriptReloadOptions {
    pub signal: CancellationToken,
    pub on_progress: Option<Rc<ReloadProgress>>,
    pub on_cutover: Option<Box<ReloadCutover>>,
}

#[derive(Debug, thiserror::Error)]
#[error("Failed to reload chat")]
pub struct ReloadWorkPanic {
    pub report: PanicReport,
    pub producer_restore_error: Option<Box<dyn Error>>,
}

pub struct TranscriptReloadService {
    options: TranscriptReloadServiceOptions,
    clock: Rc<dyn Clock>,
    tasks: tokio_util::task::TaskTracker,
}

impl TranscriptReloadService {
    pub fn new(mut options: TranscriptReloadServiceOptions) -> Self {
        let clock = options.clock.take().unwrap_or_else(|| Rc::new(SystemClock));
        Self {
            options,
            clock,
            tasks: tokio_util::task::TaskTracker::new(),
        }
    }

    pub async fn drain(&self) {
        self.tasks.close();
        self.tasks.wait().await;
    }

    pub async fn reload(
        self: &Rc<Self>,
        chat_id: &str,
        options: TranscriptReloadOptions,
    ) -> LedgerResult<TranscriptView> {
        self.require_reload_admission(chat_id)?;
        let ledger_key = self.options.ledger.capture_chat_key(chat_id)?;
        let chat_id = chat_id.to_owned();
        let service = Rc::clone(self);
        settle_owned_mutation(
            Box::pin(async move {
                let TranscriptReloadOptions {
                    signal,
                    on_progress,
                    on_cutover,
                } = options;
                let signal = TranscriptReadSignal::new(&signal);
                service
                    .options
                    .adoption
                    .ensure(&ledger_key, Some(signal))
                    .await?;
                let key = format!("chat:{chat_id}");
                service
                    .options
                    .chat_mutation_lock
                    .run_exclusive(
                        &key,
                        || {
                            service.reload_locked(
                                &chat_id,
                                &ledger_key,
                                signal,
                                on_progress.as_deref(),
                                on_cutover,
                            )
                        },
                        None,
                    )
                    .await?
            }),
            Rc::clone(&self.options.detached_failures),
            &self.tasks,
        )
        .await
    }

    async fn reload_locked(
        &self,
        chat_id: &str,
        key: &LedgerKey,
        signal: TranscriptReadSignal<'_>,
        on_progress: Option<&ReloadProgress>,
        on_cutover: Option<Box<ReloadCutover>>,
    ) -> LedgerResult<TranscriptView> {
        self.require_reload_admission(chat_id)?;
        let release = self
            .options
            .execution
            .reserve_transcript_snapshot(chat_id)
            .map_err(|cause| {
                DomainError::new(
                    ErrorCode::CHAT_RUNNING,
                    "Wait for the current chat operation to finish before reloading.",
                    409,
                    true,
                )
                .with_cause(cause)
            })?;
        let result = async {
            if self
                .options
                .execution
                .has_pending_turn_input(chat_id)
                .await?
            {
                return Err(DomainError::new(
                    ErrorCode::CHAT_RUNNING,
                    "Run or remove queued messages before reloading from native history.",
                    409,
                    false,
                )
                .into());
            }
            signal.check()?;
            self.reload_reserved(chat_id, key, signal, on_progress, on_cutover)
                .await
        }
        .await;
        release().await.and(result)
    }

    async fn reload_reserved(
        &self,
        chat_id: &str,
        key: &LedgerKey,
        signal: TranscriptReadSignal<'_>,
        on_progress: Option<&ReloadProgress>,
        on_cutover: Option<Box<ReloadCutover>>,
    ) -> LedgerResult<TranscriptView> {
        let ledger = &self.options.ledger;
        let store = ledger.store();
        let pin = ledger
            .probe_existing_writable_pinned(key)
            .await?
            .ok_or_else(session_not_found)?;
        signal.check()?;
        let entry = self.options.registry.get_chat(chat_id);
        let current = store.current_view(chat_id)?;
        let session = store.current_session(chat_id)?;
        let (Some(mut entry), Some(current)) = (entry, current) else {
            return Err(session_not_found().into());
        };
        let integration = self.options.integrations.require(
            &entry.transcript.agent_id,
            entry.transcript.executor_id.as_deref(),
        )?;
        let (Some(session), Some(importer)) = (session, integration.native_history_import) else {
            return Err(DomainError::new(
                ErrorCode::HISTORY_LOAD_FAILED,
                "This chat has no native history available to reload.",
                422,
                false,
            )
            .into());
        };
        let LedgerRowData::Session {
            detail: established,
        } = session.data
        else {
            return Err(
                crate::errors::LedgerError::Schema("Invalid current session row".into()).into(),
            );
        };
        let ReloadHistory {
            target_view_id,
            mut frozen,
            mut evidence,
        } = read_reload_history(
            store,
            chat_id,
            current.content_start_ordinal,
            signal,
            EventLoopSteps::new("ledger-reload-history"),
        )
        .await?;
        let mut steps = EventLoopSteps::new("ledger-reload");
        if let Some(pending) = entry.pending_preamble_boundary.as_ref()
            && ledger.has_preamble_boundary_proof(chat_id, pending)?
        {
            entry = self
                .options
                .registry
                .clear_pending_preamble_boundary(chat_id)?
                .ok_or_else(session_not_found)?;
        }
        self.options.registry.flush().await?;
        let mut staging = None;
        let mut attempted_view = None;
        let mut restore_producer = true;
        let result = contain_future("ledger.reload.mutation", async {
            if let Err(error) = ledger.close_producer(chat_id) {
                restore_producer = false;
                return Err(error);
            }
            drop(pin);
            let content_start_ordinal = frozen.len() as u64 + 1;
            frozen.push(LedgerRowDraft {
                at: session.at,
                provider_meta: None,
                data: LedgerRowData::Session {
                    detail: established.clone(),
                },
            });
            let session_row = frozen.len() - 1;
            if let Some(progress) = on_progress {
                progress(ChatReloadProgress {
                    phase: ChatReloadPhase::Reading,
                    rows: 0,
                })?;
            }
            let chat = self.chat_reference(
                chat_id,
                entry.transcript,
                &established,
                &integration.agent_id,
                integration.settings.as_ref(),
            )?;
            let now = || Ok(to_iso_string(self.clock.now_ms())?);
            let reading = |rows: usize| -> LedgerResult<()> {
                if let Some(progress) = on_progress {
                    progress(ChatReloadProgress {
                        phase: ChatReloadPhase::Reading,
                        rows: rows as u64,
                    })?;
                }
                Ok(())
            };
            let imported = import_native_history_drafts(NativeHistorySeedInput {
                chat,
                importer: importer.as_ref(),
                signal,
                now: &now,
                on_rows_read: Some(&reading),
                preamble_evidence: &mut evidence,
            })
            .await?;
            frozen[session_row].provider_meta = retained_preamble_history_metadata(&evidence);
            if let Some(progress) = on_progress {
                progress(ChatReloadProgress {
                    phase: ChatReloadPhase::Saving,
                    rows: imported.len() as u64,
                })?;
            }
            steps.for_each(imported, |row| frozen.push(row)).await;
            let input = StageViewInput {
                view_id: target_view_id.clone(),
                content_start_ordinal,
                rows: &frozen,
            };
            let staged_view_id = input.view_id.clone();
            let staged = staging.insert(
                store
                    .stage_view_for_key(key, &current.view_id, input, Some(signal))
                    .await?,
            );
            garcon_base::panic_containment::test_fault::maybe_panic("ledger.reload.staged");
            let pin = ledger
                .probe_existing_pinned(key)
                .await?
                .ok_or_else(session_not_found)?;
            signal.check()?;
            attempted_view = Some(staged_view_id);
            let replacement = ledger.replace_managed_current_view(staged, &pin)?;
            staging = None;
            if let Some(on_cutover) = on_cutover {
                on_cutover(&replacement);
            }
            Ok(replacement)
        })
        .await;
        if let Some(staged) = staging {
            store.discard_managed_staging_view(staged).await;
        }
        let restored = if restore_producer {
            async {
                let pin = ledger
                    .probe_existing_pinned(key)
                    .await?
                    .ok_or_else(session_not_found)?;
                let actual = store
                    .current_view_for_pin(key, &pin)?
                    .ok_or_else(session_not_found)?;
                if actual.view_id != current.view_id
                    && attempted_view.as_ref() != Some(&actual.view_id)
                {
                    return Err(LedgerError::StaleView {
                        chat_id: chat_id.to_owned(),
                        requested_view_id: current.view_id.to_string(),
                        current_view_id: actual.view_id.to_string(),
                    }
                    .into());
                }
                let reopened = (self.options.reopen_producer)(chat_id);
                drop(pin);
                reopened
            }
            .await
        } else {
            Ok(())
        };
        match result {
            Ok(result) => restored.and(result),
            Err(report) => Err(ReloadWorkPanic {
                report,
                producer_restore_error: restored.err(),
            }
            .into()),
        }
    }

    fn require_reload_admission(&self, chat_id: &str) -> LedgerResult<()> {
        if self.options.registry.get_chat(chat_id).is_none() {
            return Err(session_not_found().into());
        }
        if (self.options.ownership_transfer_pending)(chat_id) {
            return Err(handoff_pending().into());
        }
        Ok(())
    }

    fn chat_reference(
        &self,
        chat_id: &str,
        entry: RegisteredTranscriptChat,
        session: &AgentEstablishedSession,
        agent_id: &str,
        settings: &dyn AgentSettings,
    ) -> LedgerResult<AgentChatReference> {
        let raw_settings = match entry.settings_by_agent.get(agent_id) {
            Some(saved) => saved.clone(),
            None => settings.defaults()?,
        };
        let settings = settings.parse(raw_settings)?;
        if session
            .native_session
            .as_ref()
            .is_some_and(|native| native.owner_id != agent_id)
        {
            return Err(format!("Native session owner mismatch for {chat_id}").into());
        }
        Ok(AgentChatReference {
            chat_id: chat_id.into(),
            agent_id: agent_id.into(),
            agent_session_id: Some(session.agent_session_id.clone()),
            project_path: entry.project_path,
            model: entry.model,
            native_session: session.native_session.clone(),
            native_seed_receipt: session.native_seed_receipt.clone(),
            carry_over_revision: entry.carry_over_revision,
            settings,
        })
    }
}

fn session_not_found() -> DomainError {
    DomainError::new(
        ErrorCode::SESSION_NOT_FOUND,
        "Session not found",
        404,
        false,
    )
}

fn handoff_pending() -> DomainError {
    DomainError::new(
        ErrorCode::CHAT_RUNNING,
        "Wait for the agent handoff to finish before reloading.",
        409,
        true,
    )
}

pub(crate) struct ReloadHistory {
    pub target_view_id: TranscriptViewId,
    pub frozen: Vec<LedgerRowDraft>,
    pub evidence: Vec<PreambleHistoryEvidence>,
}

pub(crate) async fn read_reload_history(
    store: &TranscriptLedgerStore,
    chat_id: &str,
    content_start_ordinal: u64,
    signal: TranscriptReadSignal<'_>,
    mut steps: EventLoopSteps,
) -> LedgerResult<ReloadHistory> {
    let watermark = store.high_watermark(chat_id)?;
    let target_view_id = store.new_view_id()?;
    let mut frozen = FrozenConversationDrafts::new(target_view_id.clone());
    let mut pages = std::pin::pin!(store.row_pages_through(chat_id, &watermark, 1, Some(signal)));
    let mut collector = PreambleHistoryCollector::default();
    let mut validation = Ok(());
    while let Some(page) = pages.try_next().await? {
        for row in page {
            signal.check()?;
            if row.ordinal < content_start_ordinal {
                frozen.push(&row);
            } else if validation.is_ok() {
                validation = collector.add_row(&row);
            }
            steps.next().await;
        }
    }
    validation?;
    Ok(ReloadHistory {
        target_view_id,
        frozen: frozen.into_drafts(),
        evidence: collector.finish()?,
    })
}
