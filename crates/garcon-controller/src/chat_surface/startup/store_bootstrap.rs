//! Opening chat storage, ownership, carryover, adoption and metadata for startup.

use super::*;

pub(super) struct OpenedChatStores {
    pub(super) storage: ChatReadStorage,
    pub(super) ownership: Rc<AgentOwnershipJournal>,
    pub(super) carryover: Rc<CarryoverLifecycle>,
    pub(super) carryover_archive: Rc<CarryOverTranscriptStore>,
    pub(super) adoption: Rc<ExecutionAdoption>,
    pub(super) metadata: Rc<MetadataIndex>,
    pub(super) metadata_source: Rc<LedgerMetadataSource>,
    pub(super) chat_mutation_lock: Rc<KeyedLock>,
}

pub(super) struct OpenChatStores<'a> {
    pub(super) workspace: &'a Path,
    pub(super) providers: &'a ProviderConfiguration,
    pub(super) config: Rc<ExecutorConfigStore>,
    pub(super) instance_id: String,
    pub(super) clock: Rc<dyn Clock>,
    pub(super) logger: Rc<dyn Logger>,
    pub(super) activities: Rc<ActivityTracker>,
    pub(super) events: Rc<ChatSurfaceEvents>,
    pub(super) command_sink: Rc<GarconCommandSink>,
    pub(super) ledger_opened: Box<dyn FnOnce(Rc<TranscriptLedgerService>) + 'a>,
    #[cfg(test)]
    pub(super) store_constructor: Option<super::super::TranscriptStoreConstructor>,
}

pub(super) async fn open_chat_stores(
    foundation: &ExecutionFoundation,
    options: OpenChatStores<'_>,
) -> ExecutorResult<OpenedChatStores> {
    let OpenChatStores {
        workspace,
        providers,
        config,
        instance_id,
        clock,
        logger,
        activities,
        events,
        command_sink,
        ledger_opened,
        #[cfg(test)]
        store_constructor,
    } = options;
    providers.bind_executor_retention(foundation.retain_executor_references.clone())?;
    let mut settings_options = providers.settings_options();
    let retain_executors = foundation.retain_executor_references.clone();
    let retain_providers = settings_options.retain_provider_references.clone();
    settings_options.retain_executor_references = Some(retain_executors.clone());
    let carryover = Rc::new(CarryOverTranscriptStore::new(
        workspace,
        CarryOverTranscriptStoreOptions {
            clock: clock.clone(),
            ..Default::default()
        },
    ));
    carryover.initialize().await?;
    let storage = ChatReadStorage::open(
        workspace,
        ChatRegistryOptions {
            retain_executor_references: Some(retain_executors.clone()),
            retain_provider_references: retain_providers.clone(),
            ..Default::default()
        },
        settings_options,
        TranscriptLedgerServiceOptions {
            clock: Some(clock.clone()),
            server_instance_id: Some(instance_id),
            command_sink: Some(command_sink),
            on_listener_error: Some(Rc::new({
                let logger = logger.clone();
                move |error| logger.warn(&format!("Transcript commit listener failed: {error}"))
            })),
            ..Default::default()
        },
        activities,
        #[cfg(test)]
        store_constructor,
    )
    .await?;
    ledger_opened(storage.transcript.service.clone());
    let managed = storage.transcript.service.has_managed_lifecycle();
    if managed {
        storage
            .transcript
            .remove_unregistered_chat_directories(&storage.registry)
            .await?;
        super::super::bootstrap_ledger_views(&storage.transcript.store, &storage.registry).await?;
    }
    let ownership_transcript = Rc::new(OwnershipTranscript {
        ledger: storage.transcript.service.clone(),
        store: storage.transcript.store.clone(),
        bootstrap_chats: RefCell::new(managed.then(|| {
            storage
                .registry
                .list_chat_ids()
                .into_iter()
                .map(|id| id.to_string())
                .collect()
        })),
    });
    let ownership = AgentOwnershipJournal::open(
        workspace,
        storage.registry.clone(),
        Rc::new(OwnershipDirectory(foundation.directory.clone())),
        ownership_transcript.clone(),
        Rc::new(move |id| id == LOCAL_EXECUTOR_ID || config.get(id).is_some()),
        OwnershipJournalOptions {
            retain_executor_references: Some(retain_executors),
            retain_provider_references: retain_providers,
            clock: clock.clone(),
            ..Default::default()
        },
    )
    .await;
    ownership_transcript.bootstrap_chats.borrow_mut().take();
    // Ledger retirement stays with LedgerRetirement, which the startup cleanup drains.
    let ownership = ownership?;
    let carryover_lifecycle =
        match CarryoverLifecycle::start(&storage.registry, &ownership, &carryover).await {
            Ok(carryover) => carryover,
            Err(error) => {
                drain_startup_ownership(&ownership, logger.as_ref()).await;
                return Err(error.into());
            }
        };
    let adoption = storage.transcript_adoption(
        foundation.directory.clone(),
        carryover.clone(),
        Some(Rc::new(move |chat_id| {
            events.publish(ChatSurfaceEvent::CatalogChanged(chat_id))
        })),
        create_agent_logger("transcript-adoption"),
        clock.clone(),
    );
    let (metadata, metadata_source) = match storage.open_metadata(workspace, clock).await {
        Ok(metadata) => metadata,
        Err(error) => {
            carryover_lifecycle.close();
            drain_startup_ownership(&ownership, logger.as_ref()).await;
            return Err(error);
        }
    };
    let chat_mutation_lock = Rc::new(KeyedLock::new());
    Ok(OpenedChatStores {
        storage,
        ownership,
        carryover: carryover_lifecycle,
        carryover_archive: carryover,
        adoption,
        metadata,
        metadata_source,
        chat_mutation_lock,
    })
}

pub(super) async fn close_startup_metadata(
    metadata: &MetadataIndex,
    #[cfg(test)] gate: Option<StartupMetadataCloseGate>,
) {
    #[cfg(test)]
    let closed = match gate {
        Some(gate) => {
            gate.resume.await.unwrap();
            Some(gate.closed)
        }
        None => None,
    };
    metadata.cancel_save_waits();
    metadata.close().await;
    #[cfg(test)]
    if let Some(closed) = closed {
        closed.send(()).unwrap();
    }
    metadata.drain_saves().await;
}

pub(super) async fn drain_startup_ownership(
    ownership: &AgentOwnershipJournal,
    logger: &dyn Logger,
) {
    if tokio::time::timeout(SHUTDOWN_TIMEOUT, ownership.drain())
        .await
        .is_err()
    {
        logger.warn("server: startup ownership cleanup timed out");
    }
    let persistence = ownership.persistence();
    persistence.seal();
    persistence.wait().await;
}

struct OwnershipDirectory(Rc<AgentDirectory>);

impl OwnershipAgentDirectory for OwnershipDirectory {
    fn get(&self, agent_id: &str, executor_id: Option<&str>) -> Option<OwnershipAgent> {
        self.0
            .get(agent_id, executor_id)
            .map(|agent| OwnershipAgent {
                agent_id: agent.descriptor.id.clone(),
                settings: agent.settings.clone(),
                native_sessions: agent.native_sessions.clone(),
            })
    }
}

struct OwnershipTranscript {
    ledger: Rc<TranscriptLedgerService>,
    store: Rc<TranscriptLedgerStore>,
    bootstrap_chats: RefCell<Option<HashSet<String>>>,
}

#[async_trait(?Send)]
impl OwnershipLedger for OwnershipTranscript {
    async fn delete_chat(&self, chat_id: &str) -> ExecutorResult<()> {
        if self.ledger.has_managed_lifecycle() {
            let key = match self.store.capture_chat_key(chat_id) {
                Ok(key) => key,
                Err(error)
                    if matches!(
                        error.downcast_ref(),
                        Some(LedgerAdmissionError::UnknownChat)
                    ) && self
                        .bootstrap_chats
                        .borrow()
                        .as_ref()
                        .is_some_and(|ids| !ids.contains(chat_id)) =>
                {
                    return self.store.confirm_startup_delete_absent(chat_id).await;
                }
                Err(error) => return Err(error),
            };
            return self.ledger.delete_managed_chat(&key).await;
        }
        self.ledger.close_chat(chat_id)?;
        self.store.delete_chat_unmanaged(chat_id)
    }
}
