pub mod ledger_transcript_source;
mod preview;
#[cfg(test)]
mod shutdown_tests;

use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    error::Error,
    io,
    path::{Path, PathBuf},
    pin::pin,
    rc::Rc,
    time::Duration,
};

use async_trait::async_trait;
use futures::{Stream, StreamExt, future::LocalBoxFuture};
use garcon_base::{
    event_loop::{EventLoopSteps, yield_to_event_loop},
    json_file_store::{
        AtomicJsonWriter, AtomicWriteProgress, JsonFileStore, repair_private_permissions,
    },
    log::{Logger, create_logger},
    panic_containment::{contain_future, defer},
    stored_json::parse_stored_json,
    subscription::Subscription,
};
use garcon_contract::{
    chat_activity::{ChatActivityStatus, ChatRunOutcome},
    chat_id::ChatId,
    chat_types::{ChatMessage, ChatProcessingPhase},
};
use garcon_js::{
    Clock, InvalidTimeValue, SystemClock, date_parse::date_parse, to_iso_string, utf16,
};
use garcon_ledger::store::LedgerPin;
use garcon_stores::persistence::{DetachedWrites, Persistence};
use indexmap::IndexMap;
use serde::Serialize;
use tokio::sync::{Mutex, oneshot};

use crate::{
    ShutdownFlushPhase, ShutdownFlushProgress,
    carryover::segments::carry_over_revision,
    chat_activity_outcomes::{ActivityOutcomeAttempt, ChatActivityOutcomes},
    chat_activity_status::project_chat_activity_status,
    debounced_save::DebouncedSave,
    registry_contracts::ChatRegistryEntry,
    store::{ChatRegistry, RegistryEvent},
};

use preview::{
    first_preview, last_preview, latest_timestamp, normalize_persisted, text, timestamp,
};

const METADATA_VERSION: u64 = 1;
const METADATA_FILE: &str = "chat-metadata.json";

type BoxError = Box<dyn Error>;
type PreviewAdmission = LocalBoxFuture<'static, Result<Option<LedgerPin>, BoxError>>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMetadataIdentity {
    pub carry_over_revision: String,
    pub agent_ownership_epoch: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MetadataSource {
    Live,
    AgentPreview,
    Startup,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMetadata {
    pub chat_id: String,
    pub transcript_view_id: Option<String>,
    pub created_at: Option<String>,
    pub last_activity: Option<String>,
    pub last_message: String,
    pub first_message: String,
    pub source: MetadataSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity: Option<ChatMetadataIdentity>,
}

pub struct AgentPreviewMetadata {
    pub created_at: Option<String>,
    pub last_activity: Option<String>,
    pub last_message: Option<String>,
    pub first_message: String,
}

pub struct ExistingTranscriptPreview {
    pub preview: Option<AgentPreviewMetadata>,
}

pub trait MetadataTranscriptSource {
    fn existing_view_id(&self, chat_id: &ChatId) -> Result<Option<String>, BoxError>;

    fn pin_preview(&self, _chat_id: &ChatId) -> Option<PreviewAdmission> {
        None
    }

    fn existing_preview(
        &self,
        session: &ChatRegistryEntry,
        chat_id: &ChatId,
    ) -> Result<Option<ExistingTranscriptPreview>, BoxError>;
}

#[async_trait(?Send)]
pub trait MetadataOutcomeReader {
    async fn read_run_outcome(
        &self,
        chat_id: &ChatId,
        transcript_view_id: &str,
    ) -> Result<Option<ChatRunOutcome>, BoxError>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowMetadata {
    pub updated_at: String,
    pub journal_version: garcon_contract::js_safe_u64::JsSafeU64,
    pub status: garcon_contract::workflows::WorkflowRunStatus,
}

#[derive(Default, Serialize)]
pub struct MetadataSnapshot {
    #[serde(rename = "workflowRuns", skip_serializing_if = "IndexMap::is_empty")]
    workflows: IndexMap<ChatId, WorkflowMetadata>,
    version: u64,
    chats: IndexMap<String, ChatMetadata>,
}

#[async_trait(?Send)]
pub trait MetadataWriter {
    async fn write(&self, path: &Path, snapshot: &MetadataSnapshot) -> Result<(), BoxError>;

    async fn write_final_snapshot(
        &self,
        path: &Path,
        snapshot: &MetadataSnapshot,
        _progress: &AtomicWriteProgress,
    ) -> Result<(), BoxError> {
        self.write(path, snapshot).await
    }
}

#[async_trait(?Send)]
impl MetadataWriter for JsonFileStore {
    async fn write(&self, path: &Path, snapshot: &MetadataSnapshot) -> Result<(), BoxError> {
        self.write_json(path, snapshot)
            .await
            .map_err(|failure| failure.cause)
    }

    async fn write_final_snapshot(
        &self,
        path: &Path,
        snapshot: &MetadataSnapshot,
        progress: &AtomicWriteProgress,
    ) -> Result<(), BoxError> {
        self.write_private_json_with_progress(path, snapshot, progress)
            .await
            .map_err(|failure| failure.cause)
    }
}

pub struct MetadataIndexOptions {
    pub path: Option<PathBuf>,
    pub save_delay: Duration,
    pub clock: Rc<dyn Clock>,
    pub outcome_reader: Option<Rc<dyn MetadataOutcomeReader>>,
    pub writer: Rc<dyn MetadataWriter>,
    pub repair_logger: Rc<dyn Logger>,
}

impl Default for MetadataIndexOptions {
    fn default() -> Self {
        Self {
            path: None,
            save_delay: Duration::from_secs(1),
            clock: Rc::new(SystemClock),
            outcome_reader: None,
            writer: Rc::new(JsonFileStore::default()),
            repair_logger: Rc::new(create_logger("chats:metadata-store")),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum MetadataError {
    #[error("Chat with ID {0} already exists")]
    Duplicate(ChatId),
    #[error(transparent)]
    Clock(#[from] InvalidTimeValue),
    #[error(transparent)]
    Transcript(BoxError),
}

pub struct ValidatedMetadata {
    pub(crate) workflows: Rc<IndexMap<ChatId, WorkflowMetadata>>,
    entries: Rc<IndexMap<String, ChatMetadata>>,
    validated: Rc<HashSet<String>>,
}

impl ValidatedMetadata {
    pub fn iter(&self) -> impl Iterator<Item = (&str, &ChatMetadata)> {
        self.entries
            .iter()
            .filter(|(id, _)| self.validated.contains(*id))
            .map(|(id, entry)| (id.as_str(), entry))
    }

    pub fn get(&self, id: &str) -> Option<&ChatMetadata> {
        if !self.validated.contains(id) {
            return None;
        }
        self.entries.get(id)
    }
}

type PendingScriptApproval = dyn Fn(&ChatId) -> bool;

pub struct MetadataIndex {
    _registry_subscription: Subscription,
    registry: Rc<ChatRegistry>,
    transcripts: Rc<dyn MetadataTranscriptSource>,
    options: MetadataIndexOptions,
    workflows: RefCell<Rc<IndexMap<ChatId, WorkflowMetadata>>>,
    outcomes: ChatActivityOutcomes,
    pending_script_approval: RefCell<Box<PendingScriptApproval>>,
    entries: RefCell<Rc<IndexMap<String, ChatMetadata>>>,
    validated: RefCell<Rc<HashSet<String>>>,
    closed: Cell<bool>,
    repair_waiters: RefCell<Option<Vec<oneshot::Sender<()>>>>,
    save_timer: DebouncedSave,
    saves: DetachedWrites,
    write_lock: Mutex<()>,
    persistence: Persistence,
}

impl MetadataIndex {
    pub async fn open(
        registry: Rc<ChatRegistry>,
        transcripts: Rc<dyn MetadataTranscriptSource>,
        options: MetadataIndexOptions,
    ) -> Rc<Self> {
        let source = transcripts.clone();
        let outcomes = ChatActivityOutcomes::new(move |chat_id| {
            source.existing_view_id(chat_id).unwrap_or_else(|error| {
                warn(&format!(
                    "metadata: activity view unavailable for {chat_id}: {error}"
                ));
                None
            })
        });
        let MetadataSnapshot {
            chats: mut entries,
            mut workflows,
            ..
        } = load_persisted(options.path.as_deref()).await;
        workflows.retain(|id, _| registry.snapshot().workflow_runs.contains_key(id));
        entries.retain(|id, _| registry.has_chat(id));
        let index = Rc::new_cyclic(|owner: &std::rc::Weak<Self>| {
            let weak = owner.clone();
            let subscription = registry.subscribe(Rc::new(move |event| {
                if let RegistryEvent::ChatRemoved(id, _) = event
                    && let Some(index) = weak.upgrade()
                {
                    Rc::make_mut(&mut index.entries.borrow_mut()).shift_remove(id.as_str());
                    Rc::make_mut(&mut index.validated.borrow_mut()).remove(id.as_str());
                    index.outcomes.delete(id);
                    index.schedule_save();
                }
                Ok(())
            }));
            Self {
                _registry_subscription: subscription,
                registry,
                transcripts,
                options,
                outcomes,
                pending_script_approval: RefCell::new(Box::new(|_| false)),
                entries: RefCell::new(Rc::new(entries)),
                workflows: RefCell::new(Rc::new(workflows)),
                validated: RefCell::default(),
                closed: Cell::new(false),
                repair_waiters: RefCell::new(None),
                save_timer: DebouncedSave::default(),
                saves: DetachedWrites::new(),
                write_lock: Mutex::new(()),
                persistence: Persistence::default(),
            }
        });
        index.schedule_save();
        index
    }

    pub fn record_workflow(self: &Rc<Self>, id: &str, metadata: WorkflowMetadata) {
        let snapshot = self.registry.snapshot();
        let Some((id, _)) = snapshot.workflow_runs.get_key_value(id) else {
            return;
        };
        if self.workflows.borrow().get(id).is_some_and(|previous| {
            previous.journal_version > metadata.journal_version || previous == &metadata
        }) {
            return;
        }
        Rc::make_mut(&mut self.workflows.borrow_mut()).insert(id.clone(), metadata);
        self.schedule_save();
    }

    pub fn remove_workflow(self: &Rc<Self>, id: &ChatId) {
        if Rc::make_mut(&mut self.workflows.borrow_mut())
            .shift_remove(id)
            .is_some()
        {
            self.schedule_save();
        }
    }

    pub fn get_chat_metadata(&self, chat_id: &ChatId) -> Option<ChatMetadata> {
        self.validated_metadata().get(chat_id).cloned()
    }

    pub fn validated_metadata(&self) -> ValidatedMetadata {
        ValidatedMetadata {
            workflows: self.workflows.borrow().clone(),
            entries: self.entries.borrow().clone(),
            validated: self.validated.borrow().clone(),
        }
    }

    pub fn invalidate_transcript_view(&self, chat_id: &ChatId) {
        Rc::make_mut(&mut self.validated.borrow_mut()).remove(chat_id.as_str());
        self.outcomes.invalidate_view(chat_id);
    }

    pub fn bind_pending_script_approval(&self, pending: impl Fn(&ChatId) -> bool + 'static) {
        *self.pending_script_approval.borrow_mut() = Box::new(pending);
    }

    pub fn activity_status(
        &self,
        chat_id: &ChatId,
        phase: Option<ChatProcessingPhase>,
        pending_provider_action: bool,
    ) -> Option<ChatActivityStatus> {
        if (self.pending_script_approval.borrow())(chat_id) {
            return Some(ChatActivityStatus::PendingUserAction);
        }
        project_chat_activity_status(
            phase,
            pending_provider_action,
            self.get_run_outcome(chat_id),
        )
    }

    pub fn get_run_outcome(&self, chat_id: &ChatId) -> Option<ChatRunOutcome> {
        self.outcomes.get(chat_id)
    }

    pub fn clear_run_outcome(&self, chat_id: &ChatId, run_id: Option<&str>) {
        self.outcomes.clear(chat_id, run_id);
    }

    pub fn begin_run_attempt(&self, chat_id: &ChatId, run_id: &str) {
        self.outcomes.begin(chat_id, run_id);
        let prior = self
            .validated_metadata()
            .get(chat_id)
            .and_then(|entry| entry.last_activity.as_deref())
            .and_then(date_parse);
        let now = self.options.clock.now_ms();
        self.outcomes
            .advance_order(chat_id, now.max(prior.unwrap_or(now)));
    }

    pub fn record_active_input(&self, chat_id: &ChatId) {
        self.outcomes
            .advance_order(chat_id, self.options.clock.now_ms());
    }

    pub fn active_order_at(
        &self,
        chat_id: &ChatId,
        phase: Option<ChatProcessingPhase>,
    ) -> Option<String> {
        phase?;
        to_iso_string(self.outcomes.order_ms(chat_id)?).ok()
    }

    pub fn delete_chat_activity(&self, chat_id: &ChatId) {
        self.outcomes.delete(chat_id);
    }

    pub fn capture_failure_attempt(
        &self,
        chat_id: &ChatId,
        run_id: Option<&str>,
    ) -> Option<ActivityOutcomeAttempt> {
        self.outcomes.capture_failure(chat_id, run_id)
    }

    pub fn record_failed_attempt(&self, attempt: Option<&ActivityOutcomeAttempt>) -> bool {
        self.outcomes.fail(attempt)
    }

    pub fn capture_committed_outcome(
        &self,
        chat_id: &ChatId,
        view_id: &str,
        run_id: &str,
    ) -> Option<ActivityOutcomeAttempt> {
        self.outcomes.capture_terminal(chat_id, view_id, run_id)
    }

    pub fn record_committed_outcome(
        &self,
        attempt: Option<&ActivityOutcomeAttempt>,
        outcome: ChatRunOutcome,
    ) -> bool {
        self.outcomes.commit(attempt, outcome)
    }

    pub async fn prepare_run_outcome_repair(
        self: &Rc<Self>,
        chat_id: &ChatId,
    ) -> Option<impl FnOnce() -> bool + use<>> {
        if self.closed.get() || !self.registry.has_chat(chat_id) {
            return None;
        }
        let reader = self.options.outcome_reader.as_ref()?;
        let attempt = self.outcomes.capture_repair(chat_id)?;
        let outcome = match reader.read_run_outcome(chat_id, attempt.view_id()).await {
            Ok(outcome) => outcome,
            Err(error) => {
                warn(&format!(
                    "metadata: failed to repair run outcome for {chat_id}: {error}"
                ));
                return None;
            }
        };
        let index = self.clone();
        let chat_id = chat_id.clone();
        Some(move || {
            !index.closed.get()
                && index.registry.has_chat(&chat_id)
                && index.outcomes.restore(&attempt, outcome)
        })
    }

    pub async fn repair(self: &Rc<Self>) {
        if self.closed.get() {
            return;
        }
        let (sender, receiver) = oneshot::channel();
        let start = {
            let mut pending = self.repair_waiters.borrow_mut();
            let start = pending.is_none();
            pending.get_or_insert_with(Vec::new).push(sender);
            start
        };
        if start {
            let index = self.clone();
            let release_waiters = defer({
                let index = Rc::downgrade(self);
                move || {
                    let waiters = index.upgrade().and_then(|index| {
                        index
                            .repair_waiters
                            .try_borrow_mut()
                            .ok()
                            .and_then(|mut waiters| waiters.take())
                    });
                    for waiter in waiters.into_iter().flatten() {
                        let _ = waiter.send(());
                    }
                }
            });
            tokio::task::spawn_local(async move {
                let repair = index.repair_from_transcripts();
                if let Err(report) = contain_future("metadata.repair", repair).await {
                    report.log(
                        index.options.repair_logger.as_ref(),
                        "metadata: repair stopped",
                    );
                }
                release_waiters.run_now();
            });
        }
        let _ = receiver.await;
    }

    pub async fn close(&self) {
        self.closed.set(true);
        self.save_timer.cancel();
        let (sender, receiver) = oneshot::channel();
        if let Some(waiters) = self.repair_waiters.borrow_mut().as_mut() {
            waiters.push(sender);
        } else {
            return;
        }
        let _ = receiver.await;
    }

    pub async fn close_for_shutdown(&self, progress: &ShutdownFlushProgress) {
        progress.set_phase(ShutdownFlushPhase::JoiningMetadataClose);
        self.close().await;
    }

    async fn repair_from_transcripts(self: &Rc<Self>) {
        let repairs: Vec<_> = self
            .registry
            .list_chat_ids()
            .into_iter()
            .filter_map(|chat_id| {
                let admission = if let Some(pin) = self.transcripts.pin_preview(&chat_id) {
                    let session = self.registry.get_chat(&chat_id)?;
                    Some((session.agent_ownership_epoch, pin))
                } else {
                    None
                };
                Some((chat_id, admission))
            })
            .collect();
        let mut outcomes = Vec::new();
        for (chat_id, admission) in repairs {
            yield_to_event_loop().await;
            if self.closed.get() {
                return;
            }
            let (_pin, epoch) = if let Some((epoch, pin)) = admission {
                match pin.await {
                    Ok(pin) => (pin, Some(epoch)),
                    Err(error) => {
                        warn(&format!(
                            "metadata: failed to build metadata for {chat_id}: {error}"
                        ));
                        continue;
                    }
                }
            } else {
                (None, None)
            };
            if self.closed.get() {
                return;
            }
            if let Some(current) = self.registry.get_chat(&chat_id)
                && epoch
                    .as_ref()
                    .is_none_or(|epoch| &current.agent_ownership_epoch == epoch)
            {
                self.repair_chat_metadata(&chat_id, &current);
            } else if epoch.is_some() {
                continue;
            }
            outcomes.push((chat_id, epoch));
        }
        for (chat_id, epoch) in outcomes {
            yield_to_event_loop().await;
            if self.closed.get() {
                return;
            }
            if epoch.as_ref().is_none_or(|epoch| {
                self.registry
                    .get_chat(&chat_id)
                    .is_some_and(|current| &current.agent_ownership_epoch == epoch)
            }) && let Some(publish) = self.prepare_run_outcome_repair(&chat_id).await
            {
                publish();
            }
        }
    }

    fn repair_chat_metadata(
        self: &Rc<Self>,
        chat_id: &ChatId,
        session: &ChatRegistryEntry,
    ) -> Option<ChatMetadata> {
        match self.repair_chat(chat_id, session) {
            Ok(entry) => entry,
            Err(error) => {
                warn(&format!(
                    "metadata: failed to build metadata for {chat_id}: {error}"
                ));
                None
            }
        }
    }

    fn repair_chat(
        self: &Rc<Self>,
        chat_id: &ChatId,
        session: &ChatRegistryEntry,
    ) -> Result<Option<ChatMetadata>, BoxError> {
        let existing = self.entries.borrow().get(chat_id.as_str()).cloned();
        if let Some(existing) = existing.filter(|entry| !entry.first_message.is_empty()) {
            let view = self.transcripts.existing_view_id(chat_id)?;
            let same_view = view
                .filter(|id| !id.is_empty())
                .is_none_or(|view| Some(view) == existing.transcript_view_id);
            if same_view
                && existing.identity.as_ref().is_none_or(|identity| {
                    identity.agent_ownership_epoch == session.agent_ownership_epoch
                        && identity.carry_over_revision == revision(session)
                })
            {
                Rc::make_mut(&mut self.validated.borrow_mut()).insert(chat_id.to_string());
                return Ok(Some(existing));
            }
        }
        let transcript_view_id = self.transcripts.existing_view_id(chat_id)?;
        let Some(result) = self.transcripts.existing_preview(session, chat_id)? else {
            return Ok(None);
        };
        let preview = result.preview.as_ref();
        let first_message =
            first_preview(preview.map_or("", |preview| preview.first_message.as_str()));
        let created_at = preview.and_then(|preview| nonempty(preview.created_at.as_deref()));
        let last_activity = preview
            .and_then(|preview| nonempty(preview.last_activity.as_deref()))
            .or(created_at);
        let entry = ChatMetadata {
            chat_id: chat_id.to_string(),
            transcript_view_id,
            created_at: created_at.map(str::to_owned),
            last_activity: last_activity.map(str::to_owned),
            last_message: last_preview(
                preview
                    .and_then(|preview| nonempty(preview.last_message.as_deref()))
                    .unwrap_or(&first_message),
            ),
            first_message,
            source: MetadataSource::AgentPreview,
            identity: Some(ChatMetadataIdentity {
                carry_over_revision: revision(session),
                agent_ownership_epoch: session.agent_ownership_epoch.clone(),
            }),
        };
        self.publish(chat_id, entry.clone());
        Ok(Some(entry))
    }

    pub fn update_from_appended_messages(
        self: &Rc<Self>,
        chat_id: &ChatId,
        transcript_view_id: &str,
        messages: &[ChatMessage],
        identity: Option<ChatMetadataIdentity>,
    ) -> Result<(), MetadataError> {
        if self.view(chat_id)?.as_deref() != Some(transcript_view_id) {
            return Ok(());
        }
        let cached = self.entries.borrow().get(chat_id.as_str()).cloned();
        let current = if cached.is_some() && !self.validated.borrow().contains(chat_id.as_str()) {
            let Some(session) = self.registry.get_chat(chat_id) else {
                return Ok(());
            };
            let Some(entry) = self.repair_chat_metadata(chat_id, &session) else {
                return Ok(());
            };
            Some(entry)
        } else {
            cached.filter(|entry| entry.transcript_view_id.as_deref() == Some(transcript_view_id))
        };
        let created_at = self.or_now(
            current
                .as_ref()
                .and_then(|entry| entry.created_at.as_deref())
                .or_else(|| messages.first().map(timestamp)),
        )?;
        let first_message = nonempty(current.as_ref().map(|entry| entry.first_message.as_str()))
            .map_or_else(
                || {
                    first_preview(
                        messages
                            .iter()
                            .find_map(|message| match message {
                                ChatMessage::User(message) => nonempty(Some(&message.content)),
                                _ => None,
                            })
                            .unwrap_or_default(),
                    )
                },
                str::to_owned,
            );
        let last_message = last_preview(
            messages
                .iter()
                .rev()
                .find_map(|message| nonempty(Some(text(message))))
                .or_else(|| current.as_ref().map(|entry| entry.last_message.as_str()))
                .unwrap_or(&first_message),
        );
        let last_activity = latest_timestamp(messages)
            .or_else(|| {
                current
                    .as_ref()
                    .and_then(|entry| entry.last_activity.as_deref())
            })
            .unwrap_or(&created_at)
            .to_owned();
        self.publish(
            chat_id,
            ChatMetadata {
                chat_id: chat_id.to_string(),
                transcript_view_id: Some(transcript_view_id.into()),
                created_at: Some(created_at),
                last_activity: Some(last_activity),
                last_message,
                first_message,
                source: MetadataSource::Live,
                identity: identity.or_else(|| current.and_then(|entry| entry.identity)),
            },
        );
        Ok(())
    }

    pub async fn replace_from_transcript_view(
        self: &Rc<Self>,
        chat_id: &ChatId,
        transcript_view_id: &str,
        pages: impl Stream<Item = Result<Vec<ChatMessage>, BoxError>>,
    ) -> Result<(), MetadataError> {
        let mut pages = pin!(pages);
        let mut steps = EventLoopSteps::new("replacement-metadata");
        let mut first_message = String::new();
        let mut first_at = None;
        let mut last_text = None;
        let mut last_at = None;
        while let Some(page) = pages.next().await {
            for message in page.map_err(MetadataError::Transcript)? {
                let text = text(&message);
                if first_message.is_empty() && matches!(message, ChatMessage::User(_)) {
                    first_message = first_preview(text);
                }
                if !text.is_empty() {
                    last_text = Some(last_preview(text));
                }
                let timestamp = timestamp(&message);
                if first_at.is_none() {
                    first_at = Some(timestamp.to_owned());
                }
                if last_at
                    .as_deref()
                    .is_none_or(|last: &str| last.is_empty() || utf16::cmp(timestamp, last).is_gt())
                {
                    last_at = Some(timestamp.to_owned());
                }
                if steps.due() {
                    steps.next().await;
                }
            }
        }
        if self.view(chat_id)?.as_deref() != Some(transcript_view_id) {
            return Ok(());
        }
        let current = self.entries.borrow().get(chat_id.as_str()).cloned();
        let created_at = self.or_now(
            current
                .as_ref()
                .and_then(|entry| entry.created_at.as_deref())
                .or(first_at.as_deref()),
        )?;
        self.publish(
            chat_id,
            ChatMetadata {
                chat_id: chat_id.to_string(),
                transcript_view_id: Some(transcript_view_id.into()),
                last_activity: Some(last_at.unwrap_or_else(|| created_at.clone())),
                created_at: Some(created_at),
                last_message: last_text.unwrap_or_else(|| last_preview(&first_message)),
                first_message,
                source: MetadataSource::Live,
                identity: current.and_then(|entry| entry.identity),
            },
        );
        Ok(())
    }

    pub fn add_new_chat_metadata(
        self: &Rc<Self>,
        chat_id: &ChatId,
        first_message: &str,
    ) -> Result<(), MetadataError> {
        if self.entries.borrow().contains_key(chat_id.as_str()) {
            return Err(MetadataError::Duplicate(chat_id.clone()));
        }
        let created_at = self.or_now(None)?;
        self.publish(
            chat_id,
            ChatMetadata {
                chat_id: chat_id.to_string(),
                transcript_view_id: self.view(chat_id)?,
                last_activity: Some(created_at.clone()),
                created_at: Some(created_at),
                last_message: last_preview(first_message),
                first_message: first_preview(first_message),
                source: MetadataSource::Startup,
                identity: None,
            },
        );
        Ok(())
    }

    fn publish(self: &Rc<Self>, chat_id: &ChatId, entry: ChatMetadata) {
        Rc::make_mut(&mut self.entries.borrow_mut()).insert(chat_id.to_string(), entry);
        Rc::make_mut(&mut self.validated.borrow_mut()).insert(chat_id.to_string());
        self.schedule_save();
    }

    fn view(&self, chat_id: &ChatId) -> Result<Option<String>, MetadataError> {
        self.transcripts
            .existing_view_id(chat_id)
            .map_err(MetadataError::Transcript)
    }

    fn or_now(&self, timestamp: Option<&str>) -> Result<String, InvalidTimeValue> {
        timestamp.map_or_else(
            || to_iso_string(self.options.clock.now_ms()),
            |timestamp| Ok(timestamp.into()),
        )
    }

    fn schedule_save(self: &Rc<Self>) {
        if self.closed.get() || self.options.path.is_none() {
            return;
        }
        DebouncedSave::schedule(
            self,
            |index| &index.save_timer,
            &self.saves,
            self.options.save_delay,
            |index| async move {
                if let Err(error) = index.save().await {
                    warn(&format!("metadata: failed to save chat metadata: {error}"));
                }
            },
        );
    }

    pub async fn drain_saves(&self) {
        self.saves.drain().await;
    }

    pub async fn flush(self: &Rc<Self>) -> Result<(), BoxError> {
        self.save_timer.cancel();
        let index = self.clone();
        self.saves.run(async move { index.save().await }).await
    }

    pub fn cancel_save_waits(&self) {
        self.persistence.seal();
    }

    pub async fn flush_on_shutdown(
        &self,
        progress: &ShutdownFlushProgress,
    ) -> Result<(), BoxError> {
        progress.set_phase(ShutdownFlushPhase::DrainingSaves);
        self.drain_saves().await;
        self.cancel_save_waits();
        progress.set_phase(ShutdownFlushPhase::TakingWriteLock);
        let _lock = self.write_lock.lock().await;
        progress.set_phase(ShutdownFlushPhase::WritingFinalSnapshot);
        self.write_snapshot(Some(progress)).await
    }

    async fn save(&self) -> Result<(), BoxError> {
        if self.options.path.is_none() {
            return Ok(());
        }
        let _lock = self.persistence.lock(&self.write_lock).await?;
        self.write_snapshot(None).await
    }

    async fn write_snapshot(
        &self,
        shutdown: Option<&ShutdownFlushProgress>,
    ) -> Result<(), BoxError> {
        let Some(path) = &self.options.path else {
            return Ok(());
        };
        let snapshot = MetadataSnapshot {
            version: METADATA_VERSION,
            chats: self.entries.borrow().as_ref().clone(),
            workflows: self.workflows.borrow().as_ref().clone(),
        };
        match shutdown {
            Some(progress) => {
                self.options
                    .writer
                    .write_final_snapshot(path, &snapshot, progress.enter_writer())
                    .await
            }
            None => self.options.writer.write(path, &snapshot).await,
        }
    }
}

fn nonempty(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.is_empty())
}

fn revision(session: &ChatRegistryEntry) -> String {
    carry_over_revision(
        &session.carry_over_segments,
        session.carry_over_migration_quarantine.as_ref(),
    )
}

fn warn(message: &str) {
    create_logger("chats:metadata-store").warn(message);
}

async fn load_persisted(path: Option<&Path>) -> MetadataSnapshot {
    let Some(path) = path else {
        return MetadataSnapshot::default();
    };
    let raw = match tokio::fs::read(path).await {
        Ok(raw) => raw,
        Err(error) => {
            if error.kind() != io::ErrorKind::NotFound {
                warn(&format!("metadata: failed to load chat metadata: {error}"));
            }
            return MetadataSnapshot::default();
        }
    };
    repair_private_permissions(
        path,
        &create_logger("chats:metadata-store"),
        "metadata",
        METADATA_FILE,
    )
    .await;
    let parsed = match parse_stored_json(&String::from_utf8_lossy(&raw), METADATA_FILE) {
        Ok(parsed) => parsed,
        Err(error) => {
            warn(&format!("metadata: failed to load chat metadata: {error}"));
            return MetadataSnapshot::default();
        }
    };
    let chats = parsed
        .get("chats")
        .and_then(serde_json::Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(id, raw)| normalize_persisted(id, raw).map(|entry| (id.clone(), entry)))
        .collect();
    let workflows = parsed
        .get("workflowRuns")
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_default();
    MetadataSnapshot {
        version: METADATA_VERSION,
        chats,
        workflows,
    }
}
