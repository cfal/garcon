use std::{
    cell::{Cell, RefCell},
    collections::{HashSet, VecDeque},
    error::Error,
    io,
    path::Path,
    rc::Rc,
    time::Duration,
};

use async_trait::async_trait;
use garcon_base::json_file_store::JsonFileStore;
use garcon_base::reference_retention::ReferenceLease;
use garcon_chats::{
    agent_ownership_journal::{
        AgentOwnershipJournal, DecideHandoff, OwnershipAgent, OwnershipAgentDirectory,
        OwnershipJournalOptions, OwnershipJournalWriter, OwnershipLedger, matches_handoff_target,
    },
    agent_ownership_journal_format::{
        AgentOwnershipJournalFileV5, HandoffPhase, HandoffSource, ResolvedAgentHandoffTarget,
        TranscriptWatermark,
    },
    registry_contracts::{CarryOverMigrationQuarantine, CarryOverSegmentRef, ChatRegistrySnapshot},
    store::{
        ChatRegistry, ChatRegistryOptions, ChatRegistryPatch, NewChatRegistryEntry, RegistryEvent,
        RegistryWriteFailure, RegistryWriter,
    },
};
use garcon_contract::{
    agent_integration::{AgentSettingDescriptor, AgentSettingsEnvelope},
    api_providers::ApiProtocol,
    chat_id::parse_chat_id,
    chat_modes::{PermissionMode, ThinkingMode},
    preambles::{ChatPreambleSelection, PendingPreambleBoundary},
    trimmed_string::NonEmptyTrimmedString,
};
use garcon_interface::{
    domain_error::as_domain_error,
    native_history::{
        AgentHistoryImportRequest, AgentNativeSessionAccess, AgentNativeSessionReleaseReason,
        AgentNativeSessionReleaseRequest,
    },
    resources::ExecutorResult,
    services::AgentSettings,
    transcript::{AgentNativeSessionRef, AgentTranscriptSourceLocation},
};
use garcon_js::{
    ManualClock, OptionalNullable,
    date_parse::date_parse,
    json::{Opaque, from_str},
};
use indexmap::IndexMap;
use serde_json::json;
use tokio::{
    sync::{Notify, oneshot},
    task::LocalSet,
};

mod handoff;

const A: &str = "1783725900000200";
const B: &str = "1783725900000201";
const EXECUTOR: &str = "3502b645-222b-49d2-ac39-1c91f9fb1174";
const OTHER_EXECUTOR: &str = "d3db9fba-3add-45af-8a81-9abffcca5300";
const HANDOFF: &str = "handoff:fixture";
const FILE: &str = "agent-ownership-journal.json";
const EMPTY: &str = "{\n  \"version\": 5,\n  \"ownershipIntents\": []\n}\n";

type BoxError = Box<dyn Error>;
type DeleteGate = (oneshot::Sender<()>, oneshot::Receiver<()>);

fn workspace() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("chat-ownership-")
        .tempdir()
        .unwrap()
}

fn settings(agent: &str) -> AgentSettingsEnvelope {
    AgentSettingsEnvelope {
        owner_id: agent.into(),
        schema_version: 1,
        values: from_str(
            r#"{"b":1.0,"10":"ten","2":"two","big":9007199254740993,"exp21":1e21,"zero":-0}"#,
        )
        .unwrap(),
    }
}

fn add(registry: &Rc<ChatRegistry>, chat: &str, executor: Option<&str>, epoch: &str) {
    let mut new = NewChatRegistryEntry::new(
        parse_chat_id(&json!(chat)).unwrap(),
        "codex".into(),
        "source-model".into(),
        "/workspace/project".into(),
        ChatPreambleSelection {
            revision: 3,
            ordered_preamble_ids: Vec::new(),
        },
    );
    new.entry.agent_ownership_epoch = epoch.into();
    new.entry.agent_session_id = Some("fixture-session".into());
    new.entry
        .agent_settings_by_id
        .insert("codex".into(), settings("codex"));
    new.entry.executor_id = executor.map_or(OptionalNullable::ABSENT, |id| {
        OptionalNullable::some(id.into())
    });
    registry.add_chat(new).unwrap();
}

fn decision(chat: &str) -> DecideHandoff {
    DecideHandoff {
        operation_id: HANDOFF.into(),
        client_request_id: "fixture".into(),
        submitted_target_hash: "a".repeat(64),
        chat_id: chat.into(),
        source: HandoffSource {
            executor_id: OptionalNullable::ABSENT,
            agent_id: "codex".into(),
            agent_ownership_epoch: "source-epoch".into(),
        },
        target: ResolvedAgentHandoffTarget {
            executor_id: OptionalNullable::some(EXECUTOR.into()),
            project_path: Some("/worker/project".into()),
            agent_id: "claude".into(),
            model: "target-model".into(),
            api_provider_id: NonEmptyTrimmedString::new("fixture-provider"),
            model_endpoint_id: NonEmptyTrimmedString::new("fixture-endpoint"),
            model_protocol: Some(ApiProtocol::AnthropicMessages),
            permission_mode: PermissionMode::AcceptEdits,
            thinking_mode: ThinkingMode::Low,
            agent_settings: settings("claude"),
        },
        target_agent_ownership_epoch: "target-epoch".into(),
        watermark: TranscriptWatermark {
            view_id: "fixture-view".into(),
            ordinal: 7,
        },
    }
}

fn seed_journal(workspace: &Path, registry: &str, journal: &str) {
    std::fs::write(
        workspace.join("workspace-version.json"),
        b"{\"version\":10}
",
    )
    .unwrap();
    std::fs::write(workspace.join("chats.json"), registry).unwrap();
    std::fs::write(workspace.join(FILE), journal).unwrap();
}

async fn read(workspace: &Path) -> String {
    tokio::fs::read_to_string(workspace.join(FILE))
        .await
        .unwrap()
}

async fn open_offline_journal(
    workspace: &Path,
    registry: Rc<ChatRegistry>,
) -> Rc<AgentOwnershipJournal> {
    AgentOwnershipJournal::open(
        workspace,
        registry,
        Rc::new(Directory::default()),
        Rc::new(Ledger::default()),
        Rc::new(|_| true),
        Default::default(),
    )
    .await
    .unwrap()
}

#[derive(Default)]
struct Ledger {
    calls: RefCell<Vec<String>>,
    fail: Cell<bool>,
    gate: RefCell<Option<DeleteGate>>,
}

#[async_trait(?Send)]
impl OwnershipLedger for Ledger {
    async fn delete_chat(&self, chat_id: &str) -> Result<(), BoxError> {
        self.calls.borrow_mut().push(chat_id.into());
        let gate = self.gate.borrow_mut().take();
        if let Some((entered, proceed)) = gate {
            entered.send(()).unwrap();
            proceed.await.unwrap();
        }
        if self.fail.get() {
            return Err(io::Error::other("synthetic ledger delete failure").into());
        }
        Ok(())
    }
}

struct Settings(String);

#[async_trait(?Send)]
impl AgentSettings for Settings {
    fn describe(&self) -> &[AgentSettingDescriptor] {
        &[]
    }
    fn defaults(&self) -> ExecutorResult<AgentSettingsEnvelope> {
        Ok(settings(&self.0))
    }
    fn parse(&self, input: AgentSettingsEnvelope) -> ExecutorResult<AgentSettingsEnvelope> {
        if input.owner_id != self.0 {
            return Err("wrong owner".into());
        }
        Ok(input)
    }
    async fn migrate(&self, input: AgentSettingsEnvelope) -> ExecutorResult<AgentSettingsEnvelope> {
        self.parse(input)
    }
    fn apply_patch(
        &self,
        mut current: AgentSettingsEnvelope,
        patch: IndexMap<String, Opaque>,
    ) -> ExecutorResult<AgentSettingsEnvelope> {
        let mut values = (*current.values).clone();
        for (key, value) in patch {
            values[&key] = (*value).clone();
        }
        current.values = Opaque::from_value(values);
        self.parse(current)
    }
}

#[derive(Default)]
struct Native {
    releases: RefCell<Vec<AgentNativeSessionReleaseRequest>>,
    fail: Cell<bool>,
    gate: RefCell<Option<DeleteGate>>,
    wait_for_abort: Cell<bool>,
    abort_observed: Notify,
}

#[async_trait(?Send)]
impl AgentNativeSessionAccess for Native {
    async fn resolve_native_session(
        &self,
        request: AgentHistoryImportRequest,
    ) -> ExecutorResult<Option<AgentNativeSessionRef>> {
        Ok(request.chat.native_session)
    }
    async fn describe_source(
        &self,
        _request: AgentHistoryImportRequest,
    ) -> ExecutorResult<Option<AgentTranscriptSourceLocation>> {
        Ok(None)
    }
    async fn release(&self, request: AgentNativeSessionReleaseRequest) -> ExecutorResult<()> {
        self.releases.borrow_mut().push(request.clone());
        let gate = self.gate.borrow_mut().take();
        if let Some((entered, proceed)) = gate {
            entered.send(()).unwrap();
            proceed.await.unwrap();
        }
        if self.wait_for_abort.get() {
            request.request.signal.cancelled().await;
            self.abort_observed.notify_one();
        }
        if self.fail.get() {
            return Err(io::Error::other("synthetic release failure").into());
        }
        Ok(())
    }
}

#[derive(Default)]
struct Directory {
    online: RefCell<HashSet<String>>,
    native: Rc<Native>,
}

impl OwnershipAgentDirectory for Directory {
    fn get(&self, agent_id: &str, executor_id: Option<&str>) -> Option<OwnershipAgent> {
        self.online
            .borrow()
            .contains(executor_id.unwrap_or("local"))
            .then(|| OwnershipAgent {
                agent_id: agent_id.into(),
                settings: Rc::new(Settings(agent_id.into())),
                native_sessions: Some(self.native.clone()),
            })
    }
}

#[tokio::test]
async fn handoff_decisions_use_the_real_writers_in_both_directions() {
    LocalSet::new().run_until(async {
        let bun_dir = workspace();
        let rust_dir = workspace();
        let original: Opaque = from_str(include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ownership-handoff-decided.json"))).unwrap();
        seed_journal(bun_dir.path(), include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ownership-handoff-registry.json")), original["decided"].as_str().unwrap());
        let directory = Rc::new(Directory::default());
        let ledger = Rc::new(Ledger::default());
        let registry_read = ChatRegistry::open(bun_dir.path()).await.unwrap();
        let read_bun = AgentOwnershipJournal::open(bun_dir.path(), registry_read.clone(), directory.clone(), ledger.clone(), Rc::new(|_| true), Default::default()).await.unwrap();
        assert!(read_bun.references_api_provider("fixture-provider"));
        assert!(read_bun.references_executor(EXECUTOR));
        assert!(read_bun.blocks_executor_removal(EXECUTOR));
        assert_eq!(read_bun.pending_handoffs().len(), 1);
        assert_eq!(read_bun.pending_handoffs()[0].phase, HandoffPhase::CommitDecided);
        assert_eq!(registry_read.get_chat(A).unwrap().agent_id, "codex");
        assert!(read_bun.complete_handoff(HANDOFF).await.unwrap_err().to_string().contains("before target ownership is installed"));

        let registry_native = ChatRegistry::open(rust_dir.path()).await.unwrap();
        add(&registry_native, A, None, "source-epoch");
        registry_native.flush().await.unwrap();
        let clock = ManualClock::new(date_parse(original["intent"]["createdAt"].as_str().unwrap()).unwrap());
        let native = AgentOwnershipJournal::open(rust_dir.path(), registry_native, directory.clone(), ledger.clone(), Rc::new(|_| true), OwnershipJournalOptions { clock: Rc::new(clock), ..Default::default() }).await.unwrap();
        let first = native.decide_handoff(decision(A)).await.unwrap();
        assert_eq!(native.decide_handoff(decision(A)).await.unwrap(), first);
        assert_eq!(read(rust_dir.path()).await, original["decided"].as_str().unwrap());
        let from_rust: Opaque = from_str(include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ownership-handoff-applied.json"))).unwrap();
        assert_eq!(from_rust["decided"], original["decided"]);

        let applied = read_bun.apply_handoff_decision(HANDOFF).await.unwrap();
        assert!(matches_handoff_target(Some(&applied.entry), &first));
        assert_eq!(applied.entry.executor_id.as_deref(), Some(EXECUTOR));
        assert_eq!(applied.entry.project_path, "/worker/project");
        assert!(applied.entry.agent_session_id.is_none());
        assert!(applied.entry.native_session.is_none());
        assert!(applied.entry.native_seed_receipt.is_none());
        assert!(applied.entry.carry_over_segments.is_empty());
        assert!(matches!(applied.entry.pending_preamble_boundary, Some(PendingPreambleBoundary::AgentSwitch { ownership_epoch }) if ownership_epoch == "target-epoch"));
        assert_eq!(applied.entry.preamble_selection.revision, 3);
        assert_eq!(read(bun_dir.path()).await, from_rust["applied"].as_str().unwrap());
        assert_eq!(tokio::fs::read_to_string(registry_read.path()).await.unwrap(), from_rust["registryBytes"].as_str().unwrap());
        directory.online.borrow_mut().insert("local".into());
        read_bun.complete_handoff(HANDOFF).await.unwrap();
        assert_eq!(read(bun_dir.path()).await, from_rust["completed"].as_str().unwrap());
        assert_eq!(read(bun_dir.path()).await, EMPTY);
        assert!(!read_bun.references_executor(EXECUTOR));
        assert!(!read_bun.blocks_executor_removal(EXECUTOR));
        assert!(directory.native.releases.borrow().is_empty());
        assert!(ledger.calls.borrow().is_empty());
    }).await;
}

#[tokio::test]
async fn preserves_the_chat_preamble_selection_and_revision_across_the_roll_forward() {
    LocalSet::new()
        .run_until(async {
            let directory = workspace();
            let root = directory.path();
            let registry = ChatRegistry::open(root).await.unwrap();
            add(&registry, A, None, "source-epoch");
            let selection = ChatPreambleSelection {
                revision: 7,
                ordered_preamble_ids: vec![EXECUTOR.into(), OTHER_EXECUTOR.into()],
            };
            registry
                .update_chat_flushed(
                    A,
                    ChatRegistryPatch {
                        preamble_selection: Some(selection.clone()),
                        ..Default::default()
                    },
                )
                .await
                .unwrap()
                .unwrap();
            let journal = open_offline_journal(root, registry).await;
            journal.decide_handoff(decision(A)).await.unwrap();
            journal.drain().await;
            drop(journal);

            let registry = ChatRegistry::open(root).await.unwrap();
            let journal = open_offline_journal(root, registry).await;
            let installed = journal.apply_handoff_decision(HANDOFF).await.unwrap();
            assert_eq!(installed.entry.preamble_selection, selection);
            let boundary = Some(PendingPreambleBoundary::AgentSwitch {
                ownership_epoch: "target-epoch".into(),
            });
            assert_eq!(installed.entry.pending_preamble_boundary, boundary);
            journal.complete_handoff(HANDOFF).await.unwrap();

            let reopened = ChatRegistry::open(root).await.unwrap().get_chat(A).unwrap();
            assert_eq!(reopened.preamble_selection, selection);
            assert_eq!(reopened.pending_preamble_boundary, boundary);
            assert_eq!(read(root).await, EMPTY);
        })
        .await;
}

#[tokio::test]
async fn keeps_carryover_references_across_an_ownership_transfer() {
    LocalSet::new()
        .run_until(async {
            let directory = workspace();
            let root = directory.path();
            let registry = ChatRegistry::open(root).await.unwrap();
            add(&registry, A, None, "source-epoch");
            let segments = vec![CarryOverSegmentRef {
                id: "44444444-4444-4444-8444-444444444444".into(),
                agent_id: "claude".into(),
                model: "synthetic-model".into(),
                captured_at: "2026-01-01T00:00:00.000Z".into(),
                stored_message_count: 1,
                visible_message_count: 1,
                trailing_handoff: None,
            }];
            let quarantine = CarryOverMigrationQuarantine {
                artifact_id: "synthetic-artifact".into(),
                error_code: "CARRYOVER_PARSE_FAILED".into(),
            };
            registry
                .update_chat_flushed(
                    A,
                    ChatRegistryPatch {
                        carry_over_segments: Some(segments.clone()),
                        carry_over_migration_quarantine: Some(Some(quarantine.clone())),
                        ..Default::default()
                    },
                )
                .await
                .unwrap()
                .unwrap();
            let journal = open_offline_journal(root, registry).await;
            journal.decide_handoff(decision(A)).await.unwrap();
            let installed = journal.apply_handoff_decision(HANDOFF).await.unwrap();
            assert_eq!(installed.entry.agent_ownership_epoch, "target-epoch");
            assert_eq!(installed.entry.carry_over_segments, segments);
            assert_eq!(
                installed.entry.carry_over_migration_quarantine,
                Some(quarantine.clone())
            );
            journal.complete_handoff(HANDOFF).await.unwrap();
            let reopened = ChatRegistry::open(root).await.unwrap().get_chat(A).unwrap();
            assert_eq!(reopened.carry_over_segments, segments);
            assert_eq!(reopened.carry_over_migration_quarantine, Some(quarantine));
        })
        .await;
}

#[tokio::test]
async fn keeps_durable_handoffs_pending_at_startup_for_ledger_aware_recovery() {
    LocalSet::new()
        .run_until(async {
            let directory = workspace();
            let root = directory.path();
            let registry = ChatRegistry::open(root).await.unwrap();
            add(&registry, A, None, "source-epoch");
            add(&registry, B, None, "other-epoch");
            registry.flush().await.unwrap();
            let original_registry = tokio::fs::read(registry.path()).await.unwrap();
            let journal = open_offline_journal(root, registry).await;
            let intent = journal.decide_handoff(decision(A)).await.unwrap();
            journal.drain().await;
            drop(journal);
            let decided = read(root).await;

            let registry = ChatRegistry::open(root).await.unwrap();
            let journal = open_offline_journal(root, registry.clone()).await;
            assert_eq!(journal.pending_handoffs(), [intent]);
            assert!(journal.has_pending(A));
            assert!(!journal.has_pending(B));
            let source = registry.get_chat(A).unwrap();
            assert_eq!(source.agent_id, "codex");
            assert_eq!(source.agent_ownership_epoch, "source-epoch");
            assert_eq!(source.agent_session_id.as_deref(), Some("fixture-session"));
            assert_eq!(
                tokio::fs::read(registry.path()).await.unwrap(),
                original_registry
            );
            assert_eq!(read(root).await, decided);
        })
        .await;
}

#[tokio::test]
async fn rejects_malformed_durable_handoff_decisions() {
    LocalSet::new()
        .run_until(async {
            let directory = workspace();
            let root = directory.path();
            let registry = ChatRegistry::open(root).await.unwrap();
            add(&registry, A, None, "source-epoch");
            registry.flush().await.unwrap();
            let journal = open_offline_journal(root, registry.clone()).await;
            journal.decide_handoff(decision(A)).await.unwrap();
            journal.drain().await;
            drop(journal);
            let decided: serde_json::Value = from_str(&read(root).await).unwrap();

            let ledger = Rc::new(Ledger::default());
            for invalid in [
                json!({"viewId": "", "ordinal": 7}),
                json!({"viewId": "fixture-view", "ordinal": -1}),
            ] {
                let mut damaged = decided.clone();
                damaged["ownershipIntents"][0]["watermark"] = invalid;
                let raw = damaged.to_string();
                tokio::fs::write(root.join(FILE), &raw).await.unwrap();
                let Err(error) = AgentOwnershipJournal::open(
                    root,
                    registry.clone(),
                    Rc::new(Directory::default()),
                    ledger.clone(),
                    Rc::new(|_| true),
                    Default::default(),
                )
                .await
                else {
                    panic!("malformed handoff decision opened");
                };
                assert_eq!(error.to_string(), "Invalid agent ownership journal");
                assert_eq!(read(root).await, raw);
                assert_eq!(
                    registry.get_chat(A).unwrap().agent_ownership_epoch,
                    "source-epoch"
                );
            }
            assert!(ledger.calls.borrow().is_empty());
        })
        .await;
}

#[tokio::test]
async fn offline_delete_journals_round_trip_both_writers_and_retire_without_retargeting() {
    LocalSet::new()
        .run_until(async {
            let bun_dir = workspace();
            let rust_dir = workspace();
            let original: Opaque = from_str(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/ownership-delete.json"
            )))
            .unwrap();
            seed_journal(
                bun_dir.path(),
                include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/ownership-delete-registry.json"
                )),
                original["file"].as_str().unwrap(),
            );
            let bytes = original["file"].as_str().unwrap();
            let parsed: Opaque = from_str(bytes).unwrap();
            let entry = &parsed["ownershipIntents"][0];
            let operation = entry["operationId"].as_str().unwrap().to_owned();
            let at = date_parse(entry["createdAt"].as_str().unwrap()).unwrap();
            let agents = Rc::new(Directory::default());
            let configured = Rc::new(Cell::new(true));
            let registry = ChatRegistry::open(rust_dir.path()).await.unwrap();
            add(&registry, A, Some(EXECUTOR), "source-epoch");
            registry.flush().await.unwrap();
            let ledger = Rc::new(Ledger::default());
            let native = AgentOwnershipJournal::open(
                rust_dir.path(),
                registry.clone(),
                agents.clone(),
                ledger.clone(),
                {
                    let configured = configured.clone();
                    Rc::new(move |id| id == "local" || configured.get())
                },
                OwnershipJournalOptions {
                    operation_id: Rc::new(move || operation.clone()),
                    clock: Rc::new(ManualClock::new(at)),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            native.delete(A).await.unwrap();
            native.wait_for_provider_cleanup().await;
            assert!(!registry.has_chat(A));
            assert_eq!(*ledger.calls.borrow(), [A]);
            assert_eq!(read(rust_dir.path()).await, bytes);
            let reopened_registry = ChatRegistry::open(rust_dir.path()).await.unwrap();
            assert!(!reopened_registry.has_chat(A));
            let reopened = AgentOwnershipJournal::open(
                rust_dir.path(),
                reopened_registry,
                agents.clone(),
                Rc::new(Ledger::default()),
                Rc::new(|_| true),
                Default::default(),
            )
            .await
            .unwrap();
            assert!(reopened.has_pending(A));

            let bun_registry = ChatRegistry::open(bun_dir.path()).await.unwrap();
            let read_bun = AgentOwnershipJournal::open(
                bun_dir.path(),
                bun_registry,
                agents.clone(),
                ledger.clone(),
                {
                    let configured = configured.clone();
                    Rc::new(move |id| id == "local" || configured.get())
                },
                Default::default(),
            )
            .await
            .unwrap();
            read_bun.wait_for_provider_cleanup().await;
            assert_eq!(read(bun_dir.path()).await, bytes);
            assert!(read_bun.references_executor(EXECUTOR));
            assert!(!read_bun.blocks_executor_removal(EXECUTOR));
            let restarted = workspace();
            tokio::fs::copy(bun_dir.path().join(FILE), restarted.path().join(FILE))
                .await
                .unwrap();
            let restart_registry = ChatRegistry::open(restarted.path()).await.unwrap();
            agents.online.borrow_mut().insert("local".into());
            let forgotten = AgentOwnershipJournal::open(
                restarted.path(),
                restart_registry,
                agents.clone(),
                ledger.clone(),
                Rc::new(|id| id == "local"),
                Default::default(),
            )
            .await
            .unwrap();
            forgotten.wait_for_provider_cleanup().await;
            assert_eq!(read(restarted.path()).await, EMPTY);
            assert!(!forgotten.references_executor(EXECUTOR));
            assert!(agents.native.releases.borrow().is_empty());

            read_bun.retire_removed_executor(EXECUTOR).await.unwrap();
            assert!(read_bun.has_pending(A));
            configured.set(false);
            agents.online.borrow_mut().insert("local".into());
            read_bun.retire_removed_executor(EXECUTOR).await.unwrap();
            assert_eq!(read(bun_dir.path()).await, EMPTY);
            assert!(!read_bun.has_pending(A));
            assert!(agents.native.releases.borrow().is_empty());
            assert_eq!(*ledger.calls.borrow(), [A, A, A]);
        })
        .await;
}

#[derive(Default)]
struct GatedRegistryWriter(RefCell<Option<DeleteGate>>);

#[async_trait(?Send)]
impl RegistryWriter for GatedRegistryWriter {
    async fn write(
        &self,
        path: &Path,
        snapshot: &ChatRegistrySnapshot,
    ) -> Result<(), RegistryWriteFailure> {
        let gate = self.0.borrow_mut().take();
        if let Some((entered, proceed)) = gate {
            entered.send(()).unwrap();
            proceed.await.unwrap();
        }
        RegistryWriter::write(&JsonFileStore::default(), path, snapshot).await
    }
}

#[tokio::test]
async fn retains_offline_cleanup_without_blocking_executor_removal_after_registry_flush() {
    LocalSet::new()
        .run_until(async {
            let directory = workspace();
            let writer = Rc::new(GatedRegistryWriter::default());
            let registry = ChatRegistry::open_with_options(
                directory.path(),
                ChatRegistryOptions {
                    writer: writer.clone(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            add(&registry, A, Some(EXECUTOR), "source-epoch");
            registry.flush().await.unwrap();
            let configured = Rc::new(Cell::new(true));
            let journal = AgentOwnershipJournal::open(
                directory.path(),
                registry,
                Rc::new(Directory::default()),
                Rc::new(Ledger::default()),
                {
                    let configured = configured.clone();
                    Rc::new(move |_| configured.get())
                },
                Default::default(),
            )
            .await
            .unwrap();
            let (entered, wait) = oneshot::channel();
            let (release, proceed) = oneshot::channel();
            writer.0.replace(Some((entered, proceed)));
            let owner = journal.clone();
            let deleting = tokio::task::spawn_local(async move { owner.delete(A).await });
            wait.await.unwrap();
            assert!(journal.blocks_executor_removal(EXECUTOR));
            let prepared: Opaque = from_str(&read(directory.path()).await).unwrap();
            assert_eq!(prepared["ownershipIntents"][0]["phase"], "prepared");
            release.send(()).unwrap();
            deleting.await.unwrap().unwrap();
            journal.wait_for_provider_cleanup().await;
            assert!(journal.references_executor(EXECUTOR));
            assert!(!journal.blocks_executor_removal(EXECUTOR));
            journal.retire_removed_executor(EXECUTOR).await.unwrap();
            assert!(journal.has_pending(A));
            configured.set(false);
            journal.retire_removed_executor(EXECUTOR).await.unwrap();
            assert_eq!(read(directory.path()).await, EMPTY);
        })
        .await;
}

#[derive(Default)]
struct FaultWriter {
    faults: RefCell<VecDeque<bool>>,
    candidates: RefCell<Vec<String>>,
    retry_gate: RefCell<Option<(usize, DeleteGate)>>,
}

impl FaultWriter {
    fn hold_candidate(&self, attempt: usize) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered, started) = oneshot::channel();
        let (release, proceed) = oneshot::channel();
        let at = self.candidates.borrow().len() + attempt;
        self.retry_gate.replace(Some((at, (entered, proceed))));
        (started, release)
    }
}

#[async_trait(?Send)]
impl OwnershipJournalWriter for FaultWriter {
    async fn write(
        &self,
        path: &Path,
        journal: &AgentOwnershipJournalFileV5,
    ) -> Result<(), RegistryWriteFailure> {
        let fault = self.faults.borrow_mut().pop_front();
        self.candidates
            .borrow_mut()
            .push(serde_json::to_string(journal).unwrap());
        let attempt = self.candidates.borrow().len();
        let gate = self
            .retry_gate
            .borrow_mut()
            .take_if(|(at, _)| *at == attempt)
            .map(|(_, gate)| gate);
        if let Some((entered, proceed)) = gate {
            entered.send(()).unwrap();
            proceed.await.unwrap();
        }
        if fault != Some(false) {
            OwnershipJournalWriter::write(&JsonFileStore::default(), path, journal).await?;
        }
        match fault {
            Some(renamed) => Err(RegistryWriteFailure {
                renamed,
                cause: Box::new(io::Error::other("synthetic journal write failure")),
            }),
            None => Ok(()),
        }
    }
}

#[tokio::test]
async fn delete_rechecks_the_chat_incarnation_after_persisting_the_intent() {
    LocalSet::new()
        .run_until(async {
            for replace in [false, true] {
                let directory = workspace();
                let registry = ChatRegistry::open(directory.path()).await.unwrap();
                add(&registry, A, None, "source-epoch");
                registry.flush().await.unwrap();
                let writer = Rc::new(FaultWriter::default());
                let ledger = Rc::new(Ledger::default());
                let journal = AgentOwnershipJournal::open(
                    directory.path(),
                    registry.clone(),
                    Rc::new(Directory::default()),
                    ledger.clone(),
                    Rc::new(|_| true),
                    OwnershipJournalOptions {
                        writer: writer.clone(),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
                let (started, release) = writer.hold_candidate(1);
                let owner = journal.clone();
                let deleting = tokio::task::spawn_local(async move { owner.delete(A).await });
                started.await.unwrap();
                if replace {
                    registry
                        .remove_chat(A, garcon_chats::store::ChatRemovalReason::UserDeletion)
                        .unwrap();
                    add(&registry, A, None, "replacement-epoch");
                } else {
                    registry
                        .update_chat(
                            A,
                            ChatRegistryPatch {
                                model: Some("changed-model".into()),
                                ..Default::default()
                            },
                        )
                        .unwrap();
                }
                release.send(()).unwrap();
                let result = deleting.await.unwrap();
                if replace {
                    assert_eq!(
                        result.unwrap_err().to_string(),
                        format!("Agent delete journal target changed for chat {A}")
                    );
                    assert_eq!(
                        registry.get_chat(A).unwrap().agent_ownership_epoch,
                        "replacement-epoch"
                    );
                    assert!(ledger.calls.borrow().is_empty());
                    assert!(journal.has_pending(A));
                } else {
                    result.unwrap();
                    assert!(!registry.has_chat(A));
                    assert_eq!(ledger.calls.borrow().as_slice(), [A]);
                }
                journal.drain().await;
            }
        })
        .await;
}

#[tokio::test]
async fn an_ambiguous_intent_holds_references_and_retries_the_identical_candidate() {
    LocalSet::new()
        .run_until(async {
            let directory = workspace();
            let registry = ChatRegistry::open(directory.path()).await.unwrap();
            add(&registry, A, None, "source-epoch");
            registry.flush().await.unwrap();
            let writer = Rc::new(FaultWriter::default());
            writer.faults.borrow_mut().extend([false, true]);
            let references = Rc::new(Cell::new(0usize));
            let active = references.clone();
            let journal = AgentOwnershipJournal::open(
                directory.path(),
                registry.clone(),
                Rc::new(Directory::default()),
                Rc::new(Ledger::default()),
                Rc::new(|_| true),
                OwnershipJournalOptions {
                    writer: writer.clone(),
                    retain_executor_references: Some(Rc::new(move |next, _previous| {
                        assert!(next.iter().any(|id| id == EXECUTOR));
                        active.set(active.get() + 1);
                        let active = active.clone();
                        Ok(ReferenceLease::new(move || active.set(active.get() - 1)))
                    })),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            assert_eq!(
                journal
                    .decide_handoff(decision(A))
                    .await
                    .unwrap_err()
                    .to_string(),
                "synthetic journal write failure"
            );
            assert!(!journal.has_pending(A));
            assert!(!journal.blocks_executor_removal(EXECUTOR));
            assert_eq!(references.get(), 0);
            let (retry, release) = writer.hold_candidate(2);
            let request = journal.clone();
            let request =
                tokio::task::spawn_local(async move { request.decide_handoff(decision(A)).await });
            retry.await.unwrap();
            assert!(
                !journal.has_pending(A),
                "unconfirmed candidate was published"
            );
            assert!(journal.find_handoff(A, "fixture").is_none());
            assert!(journal.blocks_executor_removal(EXECUTOR));
            assert_eq!(references.get(), 1);
            assert_eq!(registry.get_chat(A).unwrap().agent_id, "codex");
            assert_eq!(writer.candidates.borrow()[1], writer.candidates.borrow()[2]);
            release.send(()).unwrap();
            request.await.unwrap().unwrap();
            assert!(journal.has_pending(A));
            assert_eq!(references.get(), 0);
            let decided = read(directory.path()).await;
            let mut conflict = decision(A);
            conflict.watermark.ordinal += 1;
            let rejected = journal.decide_handoff(conflict).await.unwrap_err();
            assert_eq!(
                as_domain_error(rejected.as_ref()).unwrap().code.as_str(),
                "IDEMPOTENCY_CONFLICT"
            );
            assert_eq!(writer.candidates.borrow().len(), 3);
            assert_eq!(read(directory.path()).await, decided);
        })
        .await;
}

#[tokio::test]
async fn provider_release_does_not_delay_other_controller_deletes_or_touch_recreated_chats() {
    LocalSet::new()
        .run_until(async {
            let directory = workspace();
            let registry = ChatRegistry::open(directory.path()).await.unwrap();
            add(&registry, A, Some(EXECUTOR), "source-epoch");
            add(&registry, B, Some(OTHER_EXECUTOR), "source-epoch");
            registry.flush().await.unwrap();
            let agents = Rc::new(Directory::default());
            agents
                .online
                .borrow_mut()
                .extend([EXECUTOR.to_owned(), OTHER_EXECUTOR.to_owned()]);
            let ledger = Rc::new(Ledger::default());
            let (entered, started) = oneshot::channel();
            let (release, proceed) = oneshot::channel();
            agents.native.gate.replace(Some((entered, proceed)));
            let journal = AgentOwnershipJournal::open(
                directory.path(),
                registry.clone(),
                agents.clone(),
                ledger.clone(),
                Rc::new(|_| true),
                Default::default(),
            )
            .await
            .unwrap();
            journal.delete(A).await.unwrap();
            started.await.unwrap();
            assert!(!registry.has_chat(A));
            assert_eq!(*ledger.calls.borrow(), [A]);
            let persisted: Opaque = from_str(&read(directory.path()).await).unwrap();
            assert_eq!(
                persisted["ownershipIntents"][0]["phase"],
                "registry-removed"
            );
            add(&registry, A, Some(EXECUTOR), "replacement");
            journal.delete(B).await.unwrap();
            assert_eq!(*ledger.calls.borrow(), [A, B]);
            assert_eq!(agents.native.releases.borrow().len(), 1);
            assert_eq!(
                agents.native.releases.borrow()[0].reason,
                AgentNativeSessionReleaseReason::Deleted
            );
            let mut drained = Box::pin(journal.drain());
            assert!(futures::poll!(&mut drained).is_pending());
            release.send(()).unwrap();
            drained.await;
            assert_eq!(agents.native.releases.borrow().len(), 2);
            assert_eq!(
                registry.get_chat(A).unwrap().agent_ownership_epoch,
                "replacement"
            );
            assert!(!registry.has_chat(B));
            assert_eq!(*ledger.calls.borrow(), [A, B]);
            assert_eq!(read(directory.path()).await, EMPTY);
        })
        .await;
}

#[tokio::test]
async fn a_removed_chat_stays_pending_until_its_provider_release_settles() {
    LocalSet::new()
        .run_until(async {
            let directory = workspace();
            let registry = ChatRegistry::open(directory.path()).await.unwrap();
            add(&registry, A, Some(EXECUTOR), "source-epoch");
            registry.flush().await.unwrap();
            let agents = Rc::new(Directory::default());
            agents.online.borrow_mut().insert(EXECUTOR.to_owned());
            let (entered, started) = oneshot::channel();
            let (release, proceed) = oneshot::channel();
            agents.native.gate.replace(Some((entered, proceed)));
            let journal = AgentOwnershipJournal::open(
                directory.path(),
                registry.clone(),
                agents.clone(),
                Rc::new(Ledger::default()),
                Rc::new(|_| true),
                Default::default(),
            )
            .await
            .unwrap();
            let pending_at_removal = Rc::new(Cell::new(None));
            let _subscription = registry.subscribe(Rc::new({
                let journal = journal.clone();
                let pending_at_removal = pending_at_removal.clone();
                move |event| {
                    if let RegistryEvent::ChatRemoved(chat, _) = event
                        && chat.to_string() == A
                    {
                        pending_at_removal.set(Some(journal.has_pending(A)));
                    }
                    Ok(())
                }
            }));
            journal.delete(A).await.unwrap();
            started.await.unwrap();
            assert_eq!(pending_at_removal.get(), Some(true));
            assert!(!registry.has_chat(A));
            assert!(journal.has_pending(A));
            release.send(()).unwrap();
            journal.drain().await;
            assert!(!journal.has_pending(A));
            assert_eq!(read(directory.path()).await, EMPTY);
        })
        .await;
}

#[tokio::test]
async fn failed_ledger_retirement_blocks_executor_removal_until_startup_recovers_it() {
    LocalSet::new()
        .run_until(async {
            let directory = workspace();
            let registry = ChatRegistry::open(directory.path()).await.unwrap();
            add(&registry, A, Some(EXECUTOR), "source-epoch");
            registry.flush().await.unwrap();
            let agents = Rc::new(Directory::default());
            let ledger = Rc::new(Ledger::default());
            ledger.fail.set(true);
            let journal = AgentOwnershipJournal::open(
                directory.path(),
                registry,
                agents.clone(),
                ledger.clone(),
                Rc::new(|_| false),
                Default::default(),
            )
            .await
            .unwrap();
            let error = journal.delete(A).await.unwrap_err();
            assert_eq!(error.to_string(), "synthetic ledger delete failure");
            assert!(journal.blocks_executor_removal(EXECUTOR));
            journal.retire_removed_executor(EXECUTOR).await.unwrap();
            assert!(journal.has_pending(A));
            assert!(agents.native.releases.borrow().is_empty());
            ledger.fail.set(false);
            let registry = ChatRegistry::open(directory.path()).await.unwrap();
            let reopened = AgentOwnershipJournal::open(
                directory.path(),
                registry,
                agents.clone(),
                ledger.clone(),
                Rc::new(|id| id == "local"),
                Default::default(),
            )
            .await
            .unwrap();
            reopened.wait_for_provider_cleanup().await;
            assert!(!reopened.blocks_executor_removal(EXECUTOR));
            assert_eq!(read(directory.path()).await, EMPTY);
            assert_eq!(*ledger.calls.borrow(), [A, A]);
            assert!(agents.native.releases.borrow().is_empty());
        })
        .await;
}

#[tokio::test]
async fn retains_failed_ledger_cleanup_from_each_recovered_delete_phase() {
    LocalSet::new()
        .run_until(async {
            for phase in ["prepared", "registry-removed"] {
                let directory = workspace();
                let original: Opaque = from_str(include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/ownership-delete.json"
                )))
                .unwrap();
                seed_journal(
                    directory.path(),
                    include_str!(concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/tests/fixtures/ownership-delete-registry.json"
                    )),
                    original["file"].as_str().unwrap(),
                );
                let mut durable: serde_json::Value =
                    from_str(original["file"].as_str().unwrap()).unwrap();
                durable["ownershipIntents"][0]["phase"] = json!(phase);
                let file = directory.path().join(FILE);
                let bytes = garcon_js::json::to_vec(&durable).unwrap();
                tokio::fs::write(&file, &bytes).await.unwrap();

                let agents = Rc::new(Directory::default());
                agents.online.borrow_mut().insert("local".into());
                let ledger = Rc::new(Ledger::default());
                ledger.fail.set(true);
                let configured = Rc::new(Cell::new(true));
                let executor_configured: Rc<dyn Fn(&str) -> bool> = {
                    let configured = configured.clone();
                    Rc::new(move |id| id == "local" || configured.get())
                };
                let open = async || {
                    AgentOwnershipJournal::open(
                        directory.path(),
                        ChatRegistry::open(directory.path()).await.unwrap(),
                        agents.clone(),
                        ledger.clone(),
                        executor_configured.clone(),
                        Default::default(),
                    )
                    .await
                    .unwrap()
                };
                let journal = open().await;
                assert!(journal.blocks_executor_removal(EXECUTOR), "{phase}");
                configured.set(false);
                journal.retire_removed_executor(EXECUTOR).await.unwrap();
                assert_eq!(tokio::fs::read(&file).await.unwrap(), bytes, "{phase}");
                assert_eq!(*ledger.calls.borrow(), [A]);
                assert!(agents.native.releases.borrow().is_empty());
                journal.drain().await;

                ledger.fail.set(false);
                let restarted = open().await;
                restarted.wait_for_provider_cleanup().await;
                assert_eq!(*ledger.calls.borrow(), [A, A]);
                assert_eq!(read(directory.path()).await, EMPTY);
                assert!(agents.native.releases.borrow().is_empty());
            }
        })
        .await;
}

#[tokio::test]
async fn retries_only_the_ready_executor_native_cleanup_with_or_without_restart() {
    LocalSet::new()
        .run_until(async {
            for restart in [false, true] {
                let directory = workspace();
                let registry = ChatRegistry::open(directory.path()).await.unwrap();
                add(&registry, A, Some(EXECUTOR), "source-epoch");
                add(&registry, B, Some(OTHER_EXECUTOR), "source-epoch");
                registry.flush().await.unwrap();
                let agents = Rc::new(Directory::default());
                let ledger = Rc::new(Ledger::default());
                let open = async |registry| {
                    AgentOwnershipJournal::open(
                        directory.path(),
                        registry,
                        agents.clone(),
                        ledger.clone(),
                        Rc::new(|_| true),
                        Default::default(),
                    )
                    .await
                    .unwrap()
                };
                let mut journal = open(registry).await;
                journal.delete(A).await.unwrap();
                journal.delete(B).await.unwrap();
                journal.wait_for_provider_cleanup().await;
                if restart {
                    journal.drain().await;
                    journal = open(ChatRegistry::open(directory.path()).await.unwrap()).await;
                    journal.wait_for_provider_cleanup().await;
                }
                assert!(agents.native.releases.borrow().is_empty());
                assert!(journal.has_pending(A));
                assert!(journal.has_pending(B));
                let ledger_deletes = ledger.calls.borrow().clone();
                agents.online.borrow_mut().insert(EXECUTOR.into());
                let (left, right) = tokio::join!(
                    journal.retry_provider_cleanup(EXECUTOR),
                    journal.retry_provider_cleanup(EXECUTOR),
                );
                left.unwrap();
                right.unwrap();
                {
                    let releases = agents.native.releases.borrow();
                    assert_eq!(releases.len(), 1, "restart={restart}");
                    assert_eq!(releases[0].request.chat.chat_id, A);
                }
                assert!(!journal.has_pending(A));
                assert!(journal.has_pending(B));
                assert!(!journal.references_executor(EXECUTOR));
                assert!(journal.references_executor(OTHER_EXECUTOR));
                assert_eq!(*ledger.calls.borrow(), ledger_deletes);
            }
        })
        .await;
}

#[tokio::test]
async fn release_timeout_accepts_only_positive_safe_whole_milliseconds() {
    assert_eq!(
        OwnershipJournalOptions::default().release_timeout,
        Duration::from_secs(30)
    );
    let directory = workspace();
    let registry = ChatRegistry::open(directory.path()).await.unwrap();
    let max = Duration::from_millis(9_007_199_254_740_991);
    for (release_timeout, valid) in [
        (Duration::ZERO, false),
        (Duration::from_millis(1), true),
        (Duration::from_micros(1_500), false),
        (max, true),
        (max + Duration::from_millis(1), false),
    ] {
        let result = AgentOwnershipJournal::open(
            directory.path(),
            registry.clone(),
            Rc::new(Directory::default()),
            Rc::new(Ledger::default()),
            Rc::new(|_| true),
            OwnershipJournalOptions {
                release_timeout,
                ..Default::default()
            },
        )
        .await;
        if valid {
            result.unwrap();
        } else {
            assert_eq!(
                result.err().unwrap().to_string(),
                "Ownership cleanup release timeout must be a positive integer"
            );
        }
    }
}

#[tokio::test]
async fn provider_timeout_aborts_release_and_retries_only_the_ready_executor() {
    LocalSet::new()
        .run_until(async {
            let directory = workspace();
            let registry = ChatRegistry::open(directory.path()).await.unwrap();
            add(&registry, A, Some(EXECUTOR), "source-epoch");
            add(&registry, B, Some(OTHER_EXECUTOR), "source-epoch");
            registry.flush().await.unwrap();
            let agents = Rc::new(Directory::default());
            agents.online.borrow_mut().insert(EXECUTOR.into());
            agents.native.wait_for_abort.set(true);
            let ledger = Rc::new(Ledger::default());
            let journal = AgentOwnershipJournal::open(
                directory.path(),
                registry,
                agents.clone(),
                ledger.clone(),
                Rc::new(|_| true),
                OwnershipJournalOptions {
                    release_timeout: Duration::from_millis(30),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            journal.delete(A).await.unwrap();
            journal.delete(B).await.unwrap();
            journal.wait_for_provider_cleanup().await;
            tokio::time::timeout(
                Duration::from_secs(2),
                agents.native.abort_observed.notified(),
            )
            .await
            .unwrap();
            assert!(journal.has_pending(A));
            assert!(journal.has_pending(B));
            assert_eq!(agents.native.releases.borrow().len(), 1);
            agents.native.wait_for_abort.set(false);
            agents.native.fail.set(true);
            journal.retry_provider_cleanup(EXECUTOR).await.unwrap();
            assert!(journal.has_pending(A));
            agents.native.fail.set(false);
            let (left, right) = tokio::join!(
                journal.retry_provider_cleanup(EXECUTOR),
                journal.retry_provider_cleanup(EXECUTOR)
            );
            left.unwrap();
            right.unwrap();
            assert!(!journal.has_pending(A));
            assert!(journal.has_pending(B));
            assert_eq!(
                agents
                    .native
                    .releases
                    .borrow()
                    .iter()
                    .map(|request| request.request.chat.chat_id.as_str())
                    .collect::<Vec<_>>(),
                [A, A, A]
            );
            assert_eq!(*ledger.calls.borrow(), [A, B]);
        })
        .await;
}

#[tokio::test]
async fn retains_delete_cleanup_when_provider_release_fails() {
    LocalSet::new()
        .run_until(async {
            let directory = workspace();
            let root = directory.path();
            let registry = ChatRegistry::open(root).await.unwrap();
            add(&registry, A, Some(EXECUTOR), "source-epoch");
            registry.flush().await.unwrap();
            let journal = open_offline_journal(root, registry).await;
            journal.delete(A).await.unwrap();
            journal.drain().await;
            drop(journal);
            let pending_before_restart = read(root).await;

            let agents = Rc::new(Directory::default());
            agents.online.borrow_mut().insert(EXECUTOR.into());
            agents.native.fail.set(true);
            let ledger = Rc::new(Ledger::default());
            let registry = ChatRegistry::open(root).await.unwrap();
            let journal = AgentOwnershipJournal::open(
                root,
                registry.clone(),
                agents.clone(),
                ledger.clone(),
                Rc::new(|_| true),
                Default::default(),
            )
            .await
            .unwrap();
            journal.wait_for_provider_cleanup().await;
            assert!(!registry.has_chat(A));
            assert!(journal.has_pending(A));
            assert_eq!(*ledger.calls.borrow(), [A]);
            {
                let releases = agents.native.releases.borrow();
                assert_eq!(releases.len(), 1);
                assert_eq!(releases[0].request.chat.chat_id, A);
            }
            assert_eq!(read(root).await, pending_before_restart);
        })
        .await;
}

#[tokio::test]
async fn retains_a_failed_readiness_cleanup_and_retries_on_the_next_readiness_edge() {
    LocalSet::new()
        .run_until(async {
            let directory = workspace();
            let root = directory.path();
            let registry = ChatRegistry::open(root).await.unwrap();
            add(&registry, A, Some(EXECUTOR), "source-epoch");
            registry.flush().await.unwrap();
            let agents = Rc::new(Directory::default());
            agents.online.borrow_mut().insert(EXECUTOR.into());
            agents.native.fail.set(true);
            let ledger = Rc::new(Ledger::default());
            let journal = AgentOwnershipJournal::open(
                root,
                registry.clone(),
                agents.clone(),
                ledger.clone(),
                Rc::new(|_| true),
                Default::default(),
            )
            .await
            .unwrap();
            journal.delete(A).await.unwrap();
            journal.wait_for_provider_cleanup().await;
            assert!(!registry.has_chat(A));
            assert!(journal.has_pending(A));
            assert_eq!(agents.native.releases.borrow().len(), 1);
            let retained = read(root).await;

            journal.retry_provider_cleanup(EXECUTOR).await.unwrap();
            assert_eq!(agents.native.releases.borrow().len(), 2);
            assert!(journal.has_pending(A));
            assert_eq!(read(root).await, retained);

            agents.native.fail.set(false);
            journal.retry_provider_cleanup(EXECUTOR).await.unwrap();
            assert_eq!(agents.native.releases.borrow().len(), 3);
            assert!(!journal.has_pending(A));
            assert!(!journal.references_executor(EXECUTOR));
            assert_eq!(*ledger.calls.borrow(), [A]);
            assert_eq!(read(root).await, EMPTY);
        })
        .await;
}

#[tokio::test]
async fn retires_cleanup_queued_behind_an_in_flight_release_without_resurrecting_the_intent() {
    LocalSet::new()
        .run_until(async {
            let directory = workspace();
            let root = directory.path();
            let registry = ChatRegistry::open(root).await.unwrap();
            add(&registry, A, Some(EXECUTOR), "source-epoch");
            registry.flush().await.unwrap();
            let agents = Rc::new(Directory::default());
            agents.online.borrow_mut().insert(EXECUTOR.into());
            let (entered, running) = oneshot::channel();
            let (finish, proceed) = oneshot::channel();
            agents.native.gate.replace(Some((entered, proceed)));
            let configured = Rc::new(Cell::new(true));
            let availability = configured.clone();
            let ledger = Rc::new(Ledger::default());
            let journal = AgentOwnershipJournal::open(
                root,
                registry.clone(),
                agents.clone(),
                ledger.clone(),
                Rc::new(move |id| id == "local" || availability.get()),
                Default::default(),
            )
            .await
            .unwrap();
            journal.delete(A).await.unwrap();
            running.await.unwrap();
            assert!(!registry.has_chat(A));
            assert!(journal.has_pending(A));
            configured.set(false);
            let mut retirement = std::pin::pin!(journal.retire_removed_executor(EXECUTOR));
            assert!(futures::poll!(&mut retirement).is_pending());
            agents.native.fail.set(true);
            finish.send(()).unwrap();
            retirement.await.unwrap();
            journal.wait_for_provider_cleanup().await;

            assert_eq!(agents.native.releases.borrow().len(), 1);
            assert_eq!(*ledger.calls.borrow(), [A]);
            assert!(!journal.has_pending(A));
            assert_eq!(read(root).await, EMPTY);
        })
        .await;
}

#[tokio::test]
async fn only_empty_earlier_journals_are_adopted_and_corrupt_files_are_kept() {
    LocalSet::new()
        .run_until(async {
            let directory = workspace();
            let registry = ChatRegistry::open(directory.path()).await.unwrap();
            let agents = Rc::new(Directory::default());
            let ledger = Rc::new(Ledger::default());
            let file = directory.path().join(FILE);
            let earlier = r#"{"version":3,"ownershipIntents":[],"transferCleanup":[]}"#;
            tokio::fs::write(&file, earlier).await.unwrap();
            let journal = AgentOwnershipJournal::open(
                directory.path(),
                registry.clone(),
                agents.clone(),
                ledger.clone(),
                Rc::new(|_| true),
                Default::default(),
            )
            .await
            .unwrap();
            assert!(journal.pending_handoffs().is_empty());
            assert!(!journal.has_pending(A));
            assert_eq!(read(directory.path()).await, earlier);
            let persisted: Opaque = from_str(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/ownership-handoff-decided.json"
            )))
            .unwrap();
            let old_decision = json!({"version":3,"ownershipIntents":[persisted["intent"]]});
            let old_decision = garcon_js::json::to_string(&old_decision).unwrap();
            for (raw, expected) in [
                ("{broken", "agent-ownership-journal.json is not valid JSON"),
                (old_decision.as_str(), "Invalid agent ownership journal"),
            ] {
                tokio::fs::write(&file, raw).await.unwrap();
                let Err(error) = AgentOwnershipJournal::open(
                    directory.path(),
                    registry.clone(),
                    agents.clone(),
                    ledger.clone(),
                    Rc::new(|_| true),
                    Default::default(),
                )
                .await
                else {
                    panic!("corrupt journal opened")
                };
                assert_eq!(error.to_string(), expected);
                assert_eq!(read(directory.path()).await, raw);
            }
        })
        .await;
}

#[tokio::test]
async fn recovery_installs_absent_routing_ids_from_a_blank_handoff_target() {
    LocalSet::new()
        .run_until(async {
            let dir = workspace();
            let original: Opaque =
                from_str(include_str!("../fixtures/ownership-handoff-decided.json")).unwrap();
            let decided = original["decided"]
                .as_str()
                .unwrap()
                .replace("fixture-provider", "  ")
                .replace("fixture-endpoint", "");
            seed_journal(
                dir.path(),
                include_str!("../fixtures/ownership-handoff-registry.json"),
                &decided,
            );
            let registry = ChatRegistry::open(dir.path()).await.unwrap();
            let journal = AgentOwnershipJournal::open(
                dir.path(),
                registry,
                Rc::new(Directory::default()),
                Rc::new(Ledger::default()),
                Rc::new(|_| true),
                Default::default(),
            )
            .await
            .unwrap();
            let pending = journal.pending_handoffs();
            let target = &pending[0].target.execution;
            assert!(target.api_provider_id.is_none());
            assert!(target.model_endpoint_id.is_none());
            assert_eq!(read(dir.path()).await, decided);
            let applied = journal.apply_handoff_decision(HANDOFF).await.unwrap();
            assert!(applied.entry.api_provider_id.is_none());
            assert!(applied.entry.model_endpoint_id.is_none());
        })
        .await;
}
