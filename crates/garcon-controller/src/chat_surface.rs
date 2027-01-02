mod agent_commands;
mod artifacts;
mod carryover;
mod commands;
mod fork_handoff;
mod metadata_changes;
mod preamble_changes;
mod runtime_binding;
mod settings_changes;
mod startup;
mod startup_events;

pub(crate) use startup::{
    ChatSurfaceOptions, QuiescedChatSurface, StartedChatSurface, start_chat_surface,
};

use garcon_contract::ws_events::EventKey::ChatExecutionControlUpdated;
use std::{cell::OnceCell, collections::HashSet, path::Path, rc::Rc};

use async_trait::async_trait;
use garcon_base::log::create_logger;
use garcon_base::{KeyedLock, event_loop_stalls::ActivityTracker, log::Logger};
use garcon_base::{log::AgentLogger, subscription::Subscription};
use garcon_chats::{
    agent_ownership_journal::AgentOwnershipJournal,
    chat_list_projector::{ChatListProjector, ChatListProjectorDeps, ChatListSettings},
    chat_message_reader::{CaptureResendRead, ResendCandidates, ResendRead},
    chat_processing_activity::{ChatProcessingActivity, RunningChatSource, TurnReservationSource},
    chat_row_service::ChatRowService,
    chat_transient_feed::ChatTransientFeedStore,
    last_selected_chat_state::InMemoryLastSelectedChatState,
    metadata_store::{
        MetadataIndex, MetadataIndexOptions, MetadataOutcomeReader,
        ledger_transcript_source::LedgerMetadataSource,
    },
    native_activity::{
        NativeActivityBinding, NativeTranscriptActivity, NativeTranscriptActivityOptions,
        OperationalNotice,
    },
    native_activity_page_reader::NativeActivityReaders,
    registry_contracts::ChatRegistryEntry,
    store::{ChatRegistry, ChatRegistryOptions},
    token_fitting::client::TokenFittingWorker,
};
use garcon_contract::{
    chat_activity::ChatRunOutcome, chat_id::ChatId, chat_view::ResendCandidate,
    error_codes::ErrorCode, executors::effective_executor_id, ws_events::EventKey,
};
use garcon_execution::{
    agent_registry::{AdoptionChatRegistry, AgentRegistry},
    types::ChatExecutionQueries,
};
use garcon_http::{
    compose_routes::{RouteMap, compose_routes},
    http_route_types::Route,
    routes::{
        chat_details::{
            ChatDetailsRoutes, DescribeTranscriptSource, TranscriptViewPresence,
            create_chat_details_routes,
        },
        chat_messages::{ChatMessagesRoutes, create_chat_messages_routes},
        chat_rows::create_chat_row_routes,
        chat_snapshot::{ChatSnapshotRoutes, create_chat_snapshot_routes},
        chats::{ChatListRoutes, WorkflowSidebarSummaries, create_chat_list_routes},
        combined_messages::{CombinedMessageRoutes, create_combined_message_routes},
    },
    server_event_wiring::{QueuedResendCandidates, ServerEventWiring, ServerEventWiringDeps},
    ws::{BrowserSockets, CHAT_TOPIC, ChatSessionStateHandler, ChatSubscribeHandler},
};
use garcon_interface::{
    domain_error::DomainError, resources::ExecutorResult, transcript::AgentTranscriptSourceLocation,
};
use garcon_js::{Clock, Number};
use garcon_ledger::{
    adoption::{TranscriptAdoptedListener, TranscriptAdoptionOptions, TranscriptAdoptionService},
    contracts::{LedgerRowData, transcript_view_id},
    errors::LedgerError,
    service::{TranscriptLedgerService, TranscriptLedgerServiceOptions},
    store::{
        CurrentViewError, LedgerAdmissionError, LedgerKeyError, PinAcquireError,
        TranscriptLedgerStore, TranscriptLedgerStoreOptions, TranscriptReadSignal,
        TranscriptWatermark,
    },
    view_reader::{
        HistoryReadResult, TranscriptHistoryReadError, TranscriptViewAdoption, TranscriptViewReader,
    },
};
use garcon_remote_client::{directory::AgentDirectory, executor_manager::ExecutorManager};
use garcon_stores::settings::{SettingsStore, SettingsStoreOptions};
use serde::Serialize;

use crate::execution::ExecutionAdoption;

use self::artifacts::TranscriptArtifactRoutes;

pub(crate) struct ChatReadStorage {
    pub registry: Rc<ChatRegistry>,
    pub settings: Rc<SettingsStore>,
    pub transcript: TranscriptStorage,
}

impl ChatReadStorage {
    pub(crate) async fn open(
        workspace: &Path,
        registry_options: ChatRegistryOptions,
        settings_options: SettingsStoreOptions,
        ledger_options: TranscriptLedgerServiceOptions,
        store_options: TranscriptLedgerStoreOptions,
    ) -> ExecutorResult<Self> {
        let registry = ChatRegistry::open_with_options(workspace, registry_options).await?;
        let settings = SettingsStore::open(workspace, settings_options).await?;
        let transcript = TranscriptStorage::open(workspace, ledger_options, store_options)?;
        Ok(Self {
            registry,
            settings,
            transcript,
        })
    }

    pub(crate) fn transcript_adoption(
        &self,
        on_adopted: Option<Rc<TranscriptAdoptedListener>>,
        logger: Rc<dyn AgentLogger>,
        clock: Rc<dyn Clock>,
    ) -> Rc<ExecutionAdoption> {
        Rc::new(TranscriptAdoptionService::new(TranscriptAdoptionOptions {
            store: self.transcript.store.clone(),
            registry: Rc::new(AdoptionChatRegistry::new(self.registry.clone())),
            on_adopted,
            logger: Some(logger),
            clock: Some(clock),
        }))
    }

    async fn open_metadata(
        &self,
        workspace: &Path,
        clock: Rc<dyn Clock>,
    ) -> ExecutorResult<(Rc<MetadataIndex>, Rc<LedgerMetadataSource>)> {
        let mut registered = self.registry.list_chat_ids();
        registered.extend(self.registry.snapshot().workflow_runs.keys().cloned());
        self.settings.reconcile_with_registry(&registered).await?;
        let source = Rc::new(LedgerMetadataSource::new(self.transcript.store.clone()));
        let metadata = MetadataIndex::open(
            self.registry.clone(),
            source.clone(),
            MetadataIndexOptions {
                path: Some(workspace.join("chat-metadata.json")),
                clock,
                outcome_reader: Some(Rc::new(LedgerOutcomes(self.transcript.service.clone()))),
                ..Default::default()
            },
        )
        .await;
        Ok((metadata, source))
    }
}

pub(crate) struct TranscriptStorage {
    pub store: Rc<TranscriptLedgerStore>,
    pub service: Rc<TranscriptLedgerService>,
}

pub(crate) async fn bootstrap_ledger_views(
    store: &Rc<TranscriptLedgerStore>,
    registry: &ChatRegistry,
) -> ExecutorResult<()> {
    use futures::{StreamExt, TryStreamExt, stream};

    const CONCURRENT_PROBES: usize = 4;

    stream::iter(registry.list_chat_ids())
        .map(|chat_id| observe_registered_ledger(store, chat_id))
        .buffer_unordered(CONCURRENT_PROBES)
        .try_for_each(|()| std::future::ready(Ok(())))
        .await
}

async fn observe_registered_ledger(
    store: &Rc<TranscriptLedgerStore>,
    chat_id: ChatId,
) -> ExecutorResult<()> {
    use garcon_base::{event_loop::yield_to_event_loop, log::create_logger};
    use garcon_ledger::store::{LedgerAdmissionError, LedgerKeyError, PinAcquireError};

    const PROBE_ATTEMPTS: usize = 3;

    let unobserved = |error: &dyn std::fmt::Display| {
        create_logger("ledger:bootstrap").warn(&format!(
            "Could not observe the ledger for chat {chat_id}: {error}"
        ));
    };
    let key = match store.register_chat_key(chat_id.as_str()) {
        Ok(key) => key,
        Err(error @ LedgerKeyError::Admission(LedgerAdmissionError::Sealed)) => {
            return Err(error.into());
        }
        Err(error) => {
            unobserved(&error);
            return Ok(());
        }
    };
    let mut attempts = 1;
    loop {
        match store.probe_existing_pinned(&key).await {
            Ok(_) | Err(PinAcquireError::Fenced { .. }) => return Ok(()),
            Err(PinAcquireError::ProbeFailed(_)) if attempts < PROBE_ATTEMPTS => {
                attempts += 1;
                yield_to_event_loop().await;
            }
            Err(error @ PinAcquireError::Admission(LedgerAdmissionError::Sealed)) => {
                return Err(error.into());
            }
            Err(error) => {
                unobserved(&error);
                return Ok(());
            }
        }
    }
}

impl TranscriptStorage {
    fn open(
        workspace: &Path,
        options: TranscriptLedgerServiceOptions,
        store_options: TranscriptLedgerStoreOptions,
    ) -> ExecutorResult<Self> {
        let root = workspace.join("transcript-ledgers");
        let root = root.to_string_lossy();
        let store = Rc::new(TranscriptLedgerStore::new_managed(&root, store_options)?);
        let service = Rc::new(TranscriptLedgerService::new(store.clone(), options));
        Ok(Self { store, service })
    }

    pub(crate) async fn remove_unregistered_chat_directories(
        &self,
        registry: &ChatRegistry,
    ) -> ExecutorResult<()> {
        let registered = registry.loaded_from_disk().then(|| {
            registry
                .list_chat_ids()
                .into_iter()
                .map(|id| id.to_string())
                .collect::<HashSet<_>>()
        });
        self.store
            .remove_unregistered_chat_directories(registered.as_ref())
            .await?;
        Ok(())
    }
}

pub(crate) struct ChatReadPorts {
    pub agents: Rc<AgentRegistry>,
    pub directory: Rc<AgentDirectory>,
    pub execution: Rc<dyn ChatExecutionQueries>,
    pub executors: Rc<ExecutorManager>,
    pub notify_operational_notice: Rc<OperationalNotice>,
}

pub(crate) struct ChatReadStartup {
    artifacts: Rc<TranscriptArtifactRoutes>,
    fitting: Rc<TokenFittingWorker>,
    pub registry: Rc<ChatRegistry>,
    pub settings: Rc<SettingsStore>,
    pub transcript: TranscriptStorage,
    pub adoption: Rc<dyn TranscriptViewAdoption>,
    pub ownership_journal: Rc<AgentOwnershipJournal>,
    pub metadata: Rc<MetadataIndex>,
    pub metadata_source: Rc<LedgerMetadataSource>,
    pub chat_mutation_lock: Rc<KeyedLock>,
    pub server_instance_id: String,
    pub clock: Rc<dyn Clock>,
    pub logger: Rc<dyn Logger>,
    pub ports: ChatReadPorts,
}

#[derive(Clone)]
struct ScriptChatServices {
    feeds: Rc<ChatTransientFeedStore>,
    activity: Rc<ChatProcessingActivity>,
    rows: Rc<ChatRowService>,
    documents: artifacts::TranscriptDocuments,
}

pub(crate) struct ChatReadSurface {
    script_services: ScriptChatServices,
    pub routes: RouteMap<Route>,
    pub projector: Rc<ChatListProjector>,
    pub reader: Rc<TranscriptViewReader>,
    pub metadata: Rc<MetadataIndex>,
    pub metadata_source: Rc<LedgerMetadataSource>,
    pub processing: Rc<ChatProcessingActivity>,
    pub resend_candidates: Rc<ResendCandidates>,
    queued_resend_candidates: Rc<QueuedResendCandidates>,
    needs_resend_candidates: Rc<dyn Fn(&ChatId) -> bool>,
    pub feeds: Rc<ChatTransientFeedStore>,
    pub last_selected: Rc<InMemoryLastSelectedChatState>,
    workflow_summaries: Rc<OnceCell<Rc<dyn WorkflowSidebarSummaries>>>,
    pub subscriptions: Rc<ChatSubscribeHandler>,
    pub session_state: Rc<ChatSessionStateHandler>,
}

impl ChatReadStartup {
    pub(crate) fn compose(self) -> ExecutorResult<ChatReadSurface> {
        let adoption = self.adoption;
        let reader = Rc::new(TranscriptViewReader::new(
            self.transcript.store.clone(),
            adoption.clone(),
        ));
        let metadata = self.metadata;
        let metadata_source = self.metadata_source;
        let feeds = Rc::new(ChatTransientFeedStore::new(self.server_instance_id)?);
        let selection = Rc::new(InMemoryLastSelectedChatState::default());
        let settings: Rc<dyn ChatListSettings> = Rc::new(ListSettings(self.settings.clone()));
        let processing = Rc::new(ChatProcessingActivity {
            running: Rc::new(RegistryRunningChats(self.ports.agents.clone())),
            reservations: Rc::new(ExecutionReservations(self.ports.execution.clone())),
            is_chat_executor_reconnecting: {
                let registry = self.registry.clone();
                let executors = self.ports.executors;
                Rc::new(move |chat_id| {
                    let session = registry.get_chat(chat_id);
                    let executor = effective_executor_id(
                        session
                            .as_ref()
                            .and_then(|chat| chat.executor_id.as_deref()),
                    );
                    executors.is_reconnecting(&executor)
                })
            },
        });
        let projector = Rc::new(ChatListProjector::new(ChatListProjectorDeps {
            registry: self.registry.clone(),
            settings: settings.clone(),
            metadata: metadata.clone(),
            processing_phase: {
                let processing = processing.clone();
                Rc::new(move |id| processing.phase(id))
            },
            has_pending_user_action: {
                let feeds = feeds.clone();
                Rc::new(move |id| feeds.has_pending_user_action(id))
            },
            can_reload_from_native_history: {
                let directory = self.ports.directory.clone();
                Rc::new(move |_, chat| {
                    chat.agent_session_id
                        .as_deref()
                        .is_some_and(|id| !id.is_empty())
                        && chat.native_session.is_some()
                        && directory
                            .get(&chat.agent_id, chat.executor_id.as_deref())
                            .is_some_and(|integration| integration.native_history_import.is_some())
                })
            },
        }));
        let read_resends = Rc::new({
            let directory = self.ports.directory.clone();
            let registry = self.registry.clone();
            let store = self.transcript.store.clone();
            move |chat_id: &str, through: Option<&TranscriptWatermark>| {
                read_resend_candidates(&registry, &directory, &store, chat_id, through)
            }
        });
        let resend_candidates: Rc<ResendCandidates> = Rc::new({
            let read_resends = read_resends.clone();
            move |chat_id| read_resends(chat_id, None)
        });
        let needs_resend_candidates: Rc<dyn Fn(&ChatId) -> bool> = {
            let directory = self.ports.directory.clone();
            let registry = self.registry.clone();
            Rc::new(move |chat_id| reads_resend_candidates(&registry, &directory, chat_id.as_str()))
        };
        let capture_resend_read: Rc<CaptureResendRead> = Rc::new({
            let processing = processing.clone();
            let reader = reader.clone();
            let resend_candidates = resend_candidates.clone();
            move |chat_id| -> HistoryReadResult<ResendRead> {
                let key = reader.capture_chat_key(chat_id)?;
                let chat_id = chat_id.to_owned();
                let processing = processing.clone();
                let reader = reader.clone();
                let resend_candidates = resend_candidates.clone();
                Ok(Box::new(move |view, cancellation| {
                    Box::pin(async move {
                        let view =
                            transcript_view_id(&view).map_err(TranscriptHistoryReadError::Codec)?;
                        let signal = TranscriptReadSignal::new(&cancellation);
                        signal
                            .check()
                            .map_err(TranscriptHistoryReadError::Cancelled)?;
                        let _pin = reader.pin_current_view(&key, &view, Some(signal)).await?;
                        if processing.phase(&chat_id).is_none() {
                            resend_candidates(&chat_id)
                                .map_err(TranscriptHistoryReadError::from_resend)
                        } else {
                            Ok(vec![])
                        }
                    })
                }))
            }
        });
        let history_reads = Rc::new(NativeActivityReaders {
            pages: reader.clone(),
            anchors: reader.clone(),
            native_activity: Rc::new(NativeTranscriptActivity::new(
                NativeTranscriptActivityOptions {
                    registry: self.registry.clone(),
                    store: self.transcript.store.clone(),
                    read_binding: {
                        let ledger = self.transcript.service.clone();
                        Rc::new(move |chat_id| activity_binding(&ledger, chat_id))
                    },
                    probe_for: {
                        let directory = self.ports.directory;
                        Rc::new(move |agent_id, executor_id| {
                            directory
                                .get(agent_id, executor_id)?
                                .native_activity
                                .clone()
                        })
                    },
                    owns_execution: {
                        let execution = self.ports.execution.clone();
                        Rc::new(move |chat_id| execution.owns_execution(chat_id))
                    },
                    notify_operational_notice: self.ports.notify_operational_notice,
                },
            )),
        });
        let documents = self.artifacts.documents(&projector, &reader, &self.fitting);
        let rows = Rc::new(ChatRowService {
            registry: self.registry.clone(),
            adoption: adoption.clone(),
            ledger: self.transcript.service,
            ownership_journal: self.ownership_journal,
            chat_mutation_lock: self.chat_mutation_lock,
            logger: self.logger,
        });
        let workflow_summaries = Rc::new(OnceCell::new());
        let routes = compose_routes([
            &self.artifacts.routes(
                &self.registry,
                &self.settings,
                &metadata,
                &documents,
                &reader,
            )?,
            &create_chat_list_routes(&Rc::new(ChatListRoutes {
                registry: self.registry.clone(),
                settings,
                projector: projector.clone(),
                last_selected: selection.clone(),
                workflow_summaries: workflow_summaries.clone(),
            })),
            &create_chat_details_routes(&Rc::new(ChatDetailsRoutes {
                registry: self.registry.clone(),
                metadata: metadata.clone(),
                sources: Rc::new(RegistrySources(self.ports.agents)),
                views: Rc::new(LedgerViews(self.transcript.store.clone())),
            })),
            &create_chat_snapshot_routes(&Rc::new(ChatSnapshotRoutes {
                summaries: projector.clone(),
                execution: self.ports.execution.clone(),
                pages: reader.clone(),
                feeds: feeds.clone(),
                clock: self.clock,
            })),
            &create_chat_messages_routes(&Rc::new(ChatMessagesRoutes {
                registry: self.registry.clone(),
                pages: history_reads.clone(),
                processing: processing.clone(),
                resend_candidates: capture_resend_read.clone(),
            })),
            &create_combined_message_routes(&Rc::new(CombinedMessageRoutes {
                registry: self.registry.clone(),
                reader: history_reads,
                processing: processing.clone(),
                resend_candidates: capture_resend_read,
            })),
            &create_chat_row_routes(&rows),
        ])?;
        let session_state = Rc::new(ChatSessionStateHandler {
            registry: self.registry.clone(),
            processing: processing.clone(),
            execution: self.ports.execution,
        });
        let subscriptions = Rc::new(ChatSubscribeHandler {
            registry: self.registry,
            reader: reader.clone(),
            processing: processing.clone(),
            feeds: feeds.clone(),
            resend_candidates: resend_candidates.clone(),
        });
        Ok(ChatReadSurface {
            script_services: ScriptChatServices {
                feeds: feeds.clone(),
                activity: processing.clone(),
                rows,
                documents,
            },
            routes,
            projector,
            reader,
            metadata,
            metadata_source,
            processing,
            resend_candidates,
            queued_resend_candidates: Rc::new(move |chat_id, through| {
                read_resends(chat_id, Some(through))
            }),
            needs_resend_candidates,
            feeds,
            last_selected: selection,
            workflow_summaries,
            subscriptions,
            session_state,
        })
    }
}

fn encode<T: Serialize>(key: EventKey, event: &T, logger: &dyn Logger) -> Option<Vec<u8>> {
    serde_json::to_vec(event)
        .inspect_err(|error| logger.warn(&format!("failed to broadcast {key:?}: {error}")))
        .ok()
}

fn publisher<T: Serialize + 'static>(
    sockets: &Rc<BrowserSockets>,
    key: fn(&T) -> EventKey,
) -> Rc<dyn Fn(T)> {
    let sockets = Rc::downgrade(sockets);
    let logger = create_logger("server");
    Rc::new(move |event| {
        if let Some(sockets) = sockets.upgrade()
            && let Some(payload) = encode(key(&event), &event, &logger)
        {
            sockets.publish(CHAT_TOPIC, &payload.into());
        }
    })
}

impl ChatReadSurface {
    pub(crate) fn wire_events(
        &self,
        registry: Rc<ChatRegistry>,
        ledger: &Rc<TranscriptLedgerService>,
        agents: &Rc<AgentRegistry>,
        sockets: &Rc<BrowserSockets>,
        activities: Rc<ActivityTracker>,
    ) -> (Rc<ServerEventWiring>, Subscription) {
        let wiring = ServerEventWiring::new(ServerEventWiringDeps {
            registry,
            ledger: ledger.clone(),
            metadata: self.metadata.clone(),
            processing: self.processing.clone(),
            feeds: self.feeds.clone(),
            activities,
            replace_metadata: {
                let metadata = self.metadata.clone();
                let source = self.metadata_source.clone();
                Rc::new(move |chat, view| {
                    let metadata = metadata.clone();
                    let source = source.clone();
                    Box::pin(async move { source.replace_metadata(&metadata, &chat, &view).await })
                })
            },
            resend_candidates: self.resend_candidates.clone(),
            queued_resend_candidates: self.queued_resend_candidates.clone(),
            needs_resend_candidates: self.needs_resend_candidates.clone(),
            publish: publisher(sockets, |event| event.event_key()),
            publish_execution_control: publisher(sockets, |_| ChatExecutionControlUpdated),
        });
        let unsubscribe = wiring.wire_transcript(agents);
        (wiring, unsubscribe)
    }
}

struct RegistrySources(Rc<AgentRegistry>);

#[async_trait(?Send)]
impl DescribeTranscriptSource for RegistrySources {
    async fn describe_transcript_source(
        &self,
        session: &ChatRegistryEntry,
        chat_id: &str,
    ) -> ExecutorResult<Option<AgentTranscriptSourceLocation>> {
        Ok(self.0.describe_transcript_source(session, chat_id).await)
    }
}

struct LedgerViews(Rc<TranscriptLedgerStore>);

#[derive(Debug)]
enum ViewPresenceRefusal {
    Key(LedgerKeyError),
    Pin(PinAcquireError),
    View(CurrentViewError),
}

impl ViewPresenceRefusal {
    fn admission(&self) -> Option<LedgerAdmissionError> {
        match self {
            Self::Key(LedgerKeyError::Admission(admission))
            | Self::Pin(PinAcquireError::Admission(admission))
            | Self::View(CurrentViewError::Admission(admission)) => Some(*admission),
            _ => None,
        }
    }
}

impl From<LedgerKeyError> for ViewPresenceRefusal {
    fn from(error: LedgerKeyError) -> Self {
        Self::Key(error)
    }
}

impl From<PinAcquireError> for ViewPresenceRefusal {
    fn from(error: PinAcquireError) -> Self {
        Self::Pin(error)
    }
}

impl From<CurrentViewError> for ViewPresenceRefusal {
    fn from(error: CurrentViewError) -> Self {
        Self::View(error)
    }
}

impl From<ViewPresenceRefusal> for Box<dyn std::error::Error> {
    fn from(refusal: ViewPresenceRefusal) -> Self {
        match refusal {
            ViewPresenceRefusal::Key(error) => error.into(),
            ViewPresenceRefusal::Pin(error) => error.into(),
            ViewPresenceRefusal::View(error) => error.into(),
        }
    }
}

impl LedgerViews {
    async fn current_view_exists(&self, chat_id: &str) -> Result<bool, ViewPresenceRefusal> {
        let key = self.0.capture_chat_key(chat_id)?;
        let Some(pin) = self.0.probe_existing_pinned(&key).await? else {
            return Ok(false);
        };
        Ok(self.0.current_view_for_pin(&key, &pin)?.is_some())
    }
}

#[async_trait(?Send)]
impl TranscriptViewPresence for LedgerViews {
    async fn has_current_view(&self, chat_id: &str) -> ExecutorResult<bool> {
        self.current_view_exists(chat_id)
            .await
            .map_err(chat_details_ledger_error)
    }
}

fn chat_details_ledger_error(refusal: ViewPresenceRefusal) -> Box<dyn std::error::Error> {
    match refusal.admission() {
        Some(LedgerAdmissionError::UnknownChat | LedgerAdmissionError::Retired) => {
            DomainError::new(
                ErrorCode::SESSION_NOT_FOUND,
                "Session not found",
                404,
                false,
            )
            .into()
        }
        Some(LedgerAdmissionError::Sealed) => DomainError::new(
            ErrorCode::SERVER_SHUTTING_DOWN,
            "Server is shutting down",
            503,
            true,
        )
        .into(),
        _ => refusal.into(),
    }
}

struct RegistryRunningChats(Rc<AgentRegistry>);

impl RunningChatSource for RegistryRunningChats {
    fn is_chat_running(&self, chat_id: &str) -> bool {
        self.0.is_chat_running(chat_id)
    }

    fn get_running_chat_ids_snapshot(&self) -> Vec<String> {
        self.0.get_running_chat_ids_snapshot()
    }
}

struct ExecutionReservations(Rc<dyn ChatExecutionQueries>);

impl TurnReservationSource for ExecutionReservations {
    fn is_chat_turn_reserved(&self, chat_id: &str) -> bool {
        self.0.is_chat_turn_reserved(chat_id)
    }

    fn get_turn_reserved_chat_ids(&self) -> Vec<String> {
        self.0.get_turn_reserved_chat_ids()
    }

    fn is_chat_stop_in_flight(&self, chat_id: &str) -> bool {
        self.0.is_chat_stop_in_flight(chat_id)
    }
}

fn activity_binding(
    ledger: &TranscriptLedgerService,
    chat_id: &str,
) -> ExecutorResult<Option<NativeActivityBinding>> {
    let state = ledger.native_activity_state(chat_id)?;
    let (Some(session), Some(watermark)) = (state.session, state.provider_watermark) else {
        return Ok(None);
    };
    let LedgerRowData::Session { detail } = session.data else {
        return Ok(None);
    };
    Ok(detail
        .native_session
        .map(|native_session| NativeActivityBinding {
            view_id: state.view_id,
            session_ordinal: session.ordinal,
            native_session,
            provider_ordinal: watermark.ordinal,
            provider_at: watermark.at,
        }))
}

fn reads_resend_candidates(
    registry: &ChatRegistry,
    directory: &AgentDirectory,
    chat_id: &str,
) -> bool {
    registry
        .get_chat(chat_id)
        .and_then(|chat| directory.get(&chat.agent_id, chat.executor_id.as_deref()))
        .is_some_and(|integration| integration.literal_execution.is_none())
}

fn read_resend_candidates(
    registry: &ChatRegistry,
    directory: &AgentDirectory,
    store: &TranscriptLedgerStore,
    chat_id: &str,
    through: Option<&TranscriptWatermark>,
) -> ExecutorResult<Vec<ResendCandidate>> {
    if !reads_resend_candidates(registry, directory, chat_id) {
        return Ok(vec![]);
    }
    match through {
        Some(mark) => store.resend_candidates_through(chat_id, mark),
        None => store.resend_candidates(chat_id),
    }?
    .into_iter()
    .map(|row| match row.data {
        LedgerRowData::UserInput { detail } => Ok(ResendCandidate {
            ordinal: Number(row.ordinal as f64),
            content: detail.message.display_content().into_owned(),
            attachment_names: detail
                .attachments
                .into_iter()
                .map(|attachment| attachment.name.unwrap_or_else(|| "attachment".into()))
                .collect(),
        }),
        _ => Err("Resend candidate is not a user-input row".into()),
    })
    .collect()
}

#[cfg(test)]
mod resend_candidates_tests;

#[cfg(test)]
mod chat_details_tests;

#[cfg(test)]
mod bootstrap_tests;

struct LedgerOutcomes(Rc<TranscriptLedgerService>);

#[async_trait(?Send)]
impl MetadataOutcomeReader for LedgerOutcomes {
    async fn read_run_outcome(
        &self,
        chat_id: &ChatId,
        transcript_view_id: &str,
    ) -> ExecutorResult<Option<ChatRunOutcome>> {
        let key = self.0.capture_chat_key(chat_id)?;
        let _pin = self.0.probe_existing_pinned(&key).await?.ok_or_else(|| {
            LedgerError::ViewNotInitialized {
                chat_id: chat_id.to_string(),
            }
        })?;
        let outcome = self.0.last_run_outcome(chat_id, transcript_view_id).await?;
        if self.0.capture_chat_key(chat_id)? != key {
            return Err(LedgerAdmissionError::Retired.into());
        }
        Ok(outcome)
    }
}

struct ListSettings(Rc<SettingsStore>);

impl ChatListSettings for ListSettings {
    fn pinned_chat_ids(&self) -> Vec<String> {
        self.0.snapshot().pinned_chat_ids.clone()
    }

    fn normal_chat_ids(&self) -> Vec<String> {
        self.0.snapshot().normal_chat_ids.clone()
    }

    fn archived_chat_ids(&self) -> Vec<String> {
        self.0.snapshot().archived_chat_ids.clone()
    }

    fn chat_name(&self, chat_id: &ChatId) -> Option<String> {
        self.0.chat_name(chat_id)
    }
}
