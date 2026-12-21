use std::{
    cell::{Cell, RefCell},
    time::Duration,
};

use futures::future::LocalBoxFuture;
use garcon_base::{
    json_file_store::{FileAccess, JsonFileStore, WriteFileError},
    keyed_lock::KeyedLock,
};
use garcon_chats::{
    agent_child_turn_replies::{ChildTurnReceipt, ChildTurnTerminals},
    agent_command_replies::{
        AgentCommandContext, AgentCommandControl, AgentCommandNotice, AgentCommandNotices,
        AgentCommandReplyContext, AgentCommandSource, ServerControlDisposition, ServerControlInput,
    },
    agent_start_controller::{
        AgentStartController, AgentStartControllerOptions, AgentStartSelection,
    },
    chat_id_allocator::{AllocationError, ChatIdAllocator},
    registry_contracts::ChatRegistryEntry,
    store::{ChatRegistry, ChatRegistryPatch, ChatRegistryProjectPathUpdate, NewChatRegistryEntry},
};
use garcon_contract::{
    agent_settings::create_empty_agent_settings,
    agents::{AgentCatalog, AgentCatalogEntry, AgentId},
    api_providers::ApiProviderCatalogEntry,
    chat_modes::{PermissionMode, ThinkingMode},
    garcon_command_results::parse_garcon_command_result,
    garcon_start_agent::{GarconStartAgentCommand, parse_garcon_start_agent},
    model_catalog::ModelCatalogResponse,
    preambles::ChatPreambleSelection,
    project_resolution::{ProjectResolution, ProjectUnavailableReason},
    settings::RemoteExecutionDefaults,
    start_selection::ResolvedStartSelection,
    ws_events::ChatProjectPathUpdatedPayload,
};
use garcon_interface::domain_error::DomainError;
use garcon_interface::resources::ExecutorResult;
use garcon_js::{ManualClock, OptionalNullable};
use garcon_ledger::{
    contracts::transcript_view_id,
    store::{LedgerKey, LedgerPin, WritablePinError},
};
use serde_json::{Value, json};
use tokio::{task::LocalSet, time::timeout};

use super::*;
use crate::{
    agent_start_selection_service::resolve_agent_start_selection,
    command_project_path::resolve_start_project_path,
};

const SOURCE: &str = "1000000000000001";
const CHILD: &str = "1000000001000000";
const VIEW: &str = "00000000-0000-4000-8000-000000000001";
const REMOTE: &str = "22222222-2222-4222-8222-222222222222";
const PROJECT: &str = "/synthetic/project";
const NOW_MS: i64 = 1_000_000_001_000;
const BUDGET: Duration = Duration::from_secs(10);

fn chat(id: &str) -> NewChatRegistryEntry {
    NewChatRegistryEntry::new(
        ChatId::parse_str(id).unwrap(),
        "test".into(),
        "test-model".into(),
        PROJECT.into(),
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: vec![],
        },
    )
}

fn catalog_entry() -> AgentCatalogEntry {
    serde_json::from_value(json!({
        "id": "test", "label": "Test", "kind": "agent", "executionPolicy": "conversation",
        "selectionLabel": "Model", "inputFormatByModel": {},
        "supportsCompact": false, "supportsFork": false, "supportsForkAtMessage": false,
        "supportsForkWhileRunning": false, "supportsUpdateProjectPath": false,
        "supportsSteering": false, "supportsSingleQuery": false, "supportsImages": false, "authLoginSupported": false,
        "supportedPermissionModes": ["default", "bypassPermissions"],
        "supportedThinkingModes": ["none", "high"], "supportedProtocols": [],
        "acceptsApiProviderEndpoints": false, "requiresStrictModelDiscovery": true,
        "settings": [], "defaultSettings": {"ownerId": "test", "schemaVersion": 1, "values": {}},
        "generation": null, "defaultModel": "test-model",
        "models": [{"value": "test-model", "label": "Test"}, {"value": "current-model", "label": "Current"}],
    })).unwrap()
}

struct CatalogHold {
    entered: oneshot::Sender<()>,
    release: oneshot::Receiver<()>,
    fail: bool,
}

struct Probe {
    registry: Rc<ChatRegistry>,
    lock: Rc<KeyedLock>,
    entry: RefCell<Option<AgentCatalogEntry>>,
    providers: RefCell<Vec<ApiProviderCatalogEntry>>,
    held_catalog: Cell<Option<CatalogHold>>,
    discover_error: Cell<bool>,
    check_discovery_locks: Cell<bool>,
    change_agent_each_discovery: Cell<bool>,
    lookups: RefCell<Vec<(String, String)>>,
    failure: Cell<Option<(bool, Box<dyn Error>)>>,
    unavailable: Cell<Option<ProjectUnavailableReason>>,
    admissions: RefCell<Vec<Value>>,
    actions: RefCell<Vec<&'static str>>,
    notices: RefCell<Vec<Value>>,
    replies: RefCell<Vec<Value>>,
    gates_opened: Rc<Cell<usize>>,
}

#[async_trait(?Send)]
impl AgentStartSelection for Probe {
    async fn catalog(&self, agent: &str, executor: &str) -> ExecutorResult<ModelCatalogResponse> {
        self.lookups
            .borrow_mut()
            .push((agent.into(), executor.into()));
        if self.check_discovery_locks.get() {
            self.lock
                .run_exclusive_many(
                    &[&format!("chat:{SOURCE}"), &format!("chat:{CHILD}")],
                    || async {},
                )
                .await;
        }
        if let Some(held) = self.held_catalog.take() {
            held.entered.send(()).unwrap();
            held.release.await.unwrap();
            if held.fail {
                return Err("Synthetic stale discovery failure".into());
            }
        }
        if self.discover_error.get() {
            return Err("Synthetic discovery failure".into());
        }
        if self.change_agent_each_discovery.get() {
            self.registry
                .update_chat(
                    SOURCE,
                    ChatRegistryPatch {
                        agent_id: Some(format!("{agent}-next")),
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        let entry = self.entry.borrow().clone().map(|mut entry| {
            if entry.id.as_str() != agent {
                entry.id = AgentId::new(agent);
                entry.default_settings = create_empty_agent_settings(agent);
            }
            entry
        });
        Ok(ModelCatalogResponse {
            catalog: AgentCatalog {
                agents: entry.into_iter().collect(),
                api_providers: self.providers.borrow().clone(),
            },
        })
    }

    fn resolve(
        &self,
        catalog: &ModelCatalogResponse,
        command: &GarconStartAgentCommand,
        defaults: &RemoteExecutionDefaults,
        parent: &ChatRegistryEntry,
    ) -> Result<ResolvedStartSelection, StartSelectionError> {
        resolve_agent_start_selection(
            &serde_json::to_value(catalog).unwrap(),
            command,
            defaults,
            parent,
        )
        .map(|resolved| resolved.selection)
    }
}

#[async_trait(?Send)]
impl AgentStartCommands for Probe {
    async fn submit_agent_command_start_locked(
        &self,
        input: AgentStartRequest<'_>,
        _: &CancellationToken,
        deadline: f64,
    ) -> Result<AcceptedAgentStart, AgentStartFailure> {
        assert!(deadline.is_finite());
        self.actions.borrow_mut().push("start");
        self.admissions.borrow_mut().push(json!({
            "chatId": input.chat_id, "parentChatId": input.parent_chat_id,
            "agentId": input.agent_id, "executorId": input.executor_id,
            "projectPath": input.project_path, "command": input.command,
            "selection": input.selection,
        }));
        if let Some(reason) = self.unavailable.take() {
            let error = resolve_start_project_path(input.project_path, |path| async move {
                assert_eq!(path, PROJECT);
                Ok(ProjectResolution::Unavailable { reason })
            })
            .await
            .unwrap_err();
            return Err(start_failure(error));
        }
        let failure = self.failure.take();
        if failure.as_ref().is_none_or(|(retain, _)| *retain) {
            self.registry.add_chat(chat(input.chat_id)).unwrap();
        }
        if let Some((_, error)) = failure {
            return Err(start_failure(error));
        }
        let opened = self.gates_opened.clone();
        Ok(AcceptedAgentStart {
            turn_id: "synthetic-child-turn".into(),
            start: Box::new(move || opened.set(opened.get() + 1)),
        })
    }
}

impl AgentCommandNotices for Probe {
    fn probe_existing_pinned<'a>(
        &'a self,
        _: &'a LedgerKey,
    ) -> LocalBoxFuture<'a, Result<Option<LedgerPin>, WritablePinError>> {
        Box::pin(std::future::ready(Ok(None)))
    }

    fn existing_current_view(&self, chat: &str) -> ExecutorResult<Option<TranscriptViewId>> {
        assert_eq!(chat, SOURCE);
        Ok(Some(transcript_view_id(VIEW).unwrap()))
    }

    fn append_notice(
        &self,
        chat: &str,
        view: &TranscriptViewId,
        notice: AgentCommandNotice,
    ) -> ExecutorResult<()> {
        assert_eq!((chat, view.as_str()), (SOURCE, VIEW));
        self.actions.borrow_mut().push("notice");
        self.notices
            .borrow_mut()
            .push(serde_json::to_value(notice.detail)?);
        Ok(())
    }
}

#[async_trait(?Send)]
impl AgentCommandControl for Probe {
    async fn deliver_server_control_input(
        &self,
        chat: &str,
        input: ServerControlInput,
        _: &CancellationToken,
    ) -> ExecutorResult<ServerControlDisposition> {
        assert_eq!((chat, input.transcript_view_id.as_str()), (SOURCE, VIEW));
        assert!(input.receipt.is_none());
        self.actions.borrow_mut().push("reply");
        self.replies.borrow_mut().push(serde_json::to_value(
            parse_garcon_command_result(&input.content).unwrap(),
        )?);
        Ok(ServerControlDisposition::Queued)
    }

    async fn queue_server_control_input(
        &self,
        _: &str,
        _: ServerControlInput,
        _: &CancellationToken,
    ) -> ExecutorResult<ServerControlDisposition> {
        panic!("a delegated Start result uses control delivery")
    }
}

impl ChildTurnTerminals for Probe {
    fn wait_for_turn_terminal(
        &self,
        _: &str,
        _: &str,
        _: CancellationToken,
    ) -> LocalBoxFuture<'static, ExecutorResult<Option<ChildTurnReceipt>>> {
        panic!("async requests do not wait for the child")
    }
}

struct Fixture {
    root: tempfile::TempDir,
    probe: Rc<Probe>,
    controller: AgentStartController,
    allocator: Rc<ChatIdAllocator>,
    tasks: TaskTracker,
}

impl Fixture {
    async fn open(remote: bool) -> Self {
        Self::open_with_chats(remote, false).await
    }

    async fn open_with_chats(remote: bool, fill_allocator_range: bool) -> Self {
        let root = tempfile::tempdir().unwrap();
        if fill_allocator_range {
            let occupied = serde_json::to_value(chat(CHILD).entry).unwrap();
            let sessions: serde_json::Map<String, Value> = (NOW_MS * 1000..NOW_MS * 1000 + 10_000)
                .map(|id| (id.to_string(), occupied.clone()))
                .collect();
            tokio::fs::write(
                root.path().join("chats.json"),
                serde_json::to_vec(&json!({"version": 6, "sessions": sessions})).unwrap(),
            )
            .await
            .unwrap();
        }
        let registry = ChatRegistry::open(root.path()).await.unwrap();
        let mut parent = chat(SOURCE);
        parent.entry.permission_mode = PermissionMode::BypassPermissions;
        if remote {
            parent.entry.executor_id = OptionalNullable::some(REMOTE.into());
        }
        registry.add_chat(parent).unwrap();
        registry.flush().await.unwrap();
        let lock = Rc::new(KeyedLock::default());
        let probe = Rc::new(Probe {
            registry: registry.clone(),
            lock: lock.clone(),
            entry: RefCell::new(Some(catalog_entry())),
            providers: RefCell::default(),
            held_catalog: Cell::default(),
            discover_error: Cell::default(),
            check_discovery_locks: Cell::default(),
            change_agent_each_discovery: Cell::default(),
            lookups: RefCell::default(),
            failure: Cell::default(),
            unavailable: Cell::default(),
            admissions: RefCell::default(),
            actions: RefCell::default(),
            notices: RefCell::default(),
            replies: RefCell::default(),
            gates_opened: Rc::default(),
        });
        let tasks = TaskTracker::new();
        let allocator = Rc::new(ChatIdAllocator::new(Rc::new(ManualClock::new(NOW_MS))));
        let controller = AgentStartController::new(AgentStartControllerOptions {
            context: AgentCommandContext {
                replies: AgentCommandReplyContext {
                    chat_exists: Rc::new({
                        let registry = registry.clone();
                        move |chat| registry.has_chat(chat)
                    }),
                    notices: probe.clone(),
                    execution: probe.clone(),
                    chat_mutation_lock: lock,
                    clock: Rc::new(ManualClock::new(0)),
                    tasks: tasks.clone(),
                },
                is_enabled: Rc::new(|| true),
            },
            registry,
            selection: probe.clone(),
            execution_defaults: Rc::new(|| {
                serde_json::from_value(json!({
                "global": {"permissionMode": "default", "thinkingMode": "high", "agentSettingsById": {}},
                "byAgent": {},
            })).unwrap()
            }),
            commands: probe.clone(),
            chat_ids: allocator.clone(),
            turns: probe.clone(),
            new_id: Rc::new(|| "synthetic-id".into()),
        });
        Self {
            root,
            probe,
            controller,
            allocator,
            tasks,
        }
    }

    fn request(&self, attributes: &str) {
        self.controller.request(
            AgentCommandSource {
                chat_id: SOURCE.into(), view_id: transcript_view_id(VIEW).unwrap(),
                request_ordinal: 2, run_id: Some("run-1".into()), at: "2030-01-01T00:00:00.000Z".into(),
            },
            parse_garcon_start_agent(&format!(
                "<garcon-start-agent ref=\"task\" async=\"true\" {attributes}>Synthetic child task</garcon-start-agent>"
            )).unwrap(),
        );
    }

    fn hold_catalog(&self, fail: bool) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered, observed) = oneshot::channel();
        let (release, held) = oneshot::channel();
        self.probe.held_catalog.set(Some(CatalogHold {
            entered,
            release: held,
            fail,
        }));
        (observed, release)
    }

    async fn drain(&self) {
        self.tasks.close();
        timeout(BUDGET, self.tasks.wait())
            .await
            .expect("delegated Start drained");
        self.probe.registry.flush().await.unwrap();
    }

    async fn change_project(&self) {
        self.probe
            .registry
            .update_project_path(
                SOURCE,
                ChatRegistryProjectPathUpdate {
                    path: ChatProjectPathUpdatedPayload {
                        chat_id: SOURCE.into(),
                        project_path: "/synthetic/current".into(),
                        effective_project_key: "/synthetic/current".into(),
                        previous_project_path: PROJECT.into(),
                    },
                    native_session: OptionalNullable::ABSENT,
                },
            )
            .await
            .unwrap()
            .unwrap();
    }

    fn assert_outcome(&self, outcome: Value) {
        let mut expected = json!({
            "type": "agent-start-outcome", "ref": "task", "async": true,
            "requestViewId": VIEW, "requestOrdinal": 2,
        });
        expected
            .as_object_mut()
            .unwrap()
            .extend(outcome.as_object().unwrap().clone());
        assert_eq!(*self.probe.notices.borrow(), [expected.clone()]);
        assert_eq!(*self.probe.replies.borrow(), [expected]);
    }

    fn assert_rejected_before_admission(&self, reason: &str) {
        assert!(self.probe.admissions.borrow().is_empty());
        assert_eq!(*self.probe.actions.borrow(), ["notice", "reply"]);
        self.assert_outcome(json!({"status": "rejected", "reason": reason}));
    }
}

#[tokio::test]
async fn rejects_ambiguous_provider_names_with_a_correlated_result_and_no_child_admission() {
    LocalSet::new()
        .run_until(async {
            for accepts_endpoints in [true, false] {
                let f = Fixture::open(false).await;
                f.probe
                    .entry
                    .borrow_mut()
                    .as_mut()
                    .unwrap()
                    .accepts_api_provider_endpoints = accepts_endpoints;
                *f.probe.providers.borrow_mut() = ["first", "second"]
                    .map(|id| ApiProviderCatalogEntry {
                        id: id.into(),
                        revision: 1,
                        label: "Example Proxy".into(),
                        template_id: None,
                        created_at: "2030-01-01T00:00:00.000Z".into(),
                        updated_at: "2030-01-01T00:00:00.000Z".into(),
                        endpoints: vec![],
                    })
                    .into();
                f.request("agent=\"test\" model=\"test-model\" provider=\"Example Proxy\"");
                f.drain().await;
                f.assert_rejected_before_admission("ambiguous-provider");
                assert_eq!(f.probe.registry.list_chat_ids().len(), 1);
            }
        })
        .await;
}

#[tokio::test]
async fn acknowledges_allocator_exhaustion_without_admitting_child_work() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open_with_chats(false, true).await;
            assert!(matches!(
                f.allocator.allocate(|id| f.probe.registry.has_chat(id)),
                Err(AllocationError::Exhausted)
            ));
            f.request("agent=\"test\" model=\"test-model\"");
            f.drain().await;
            f.assert_rejected_before_admission("action-failed");
            assert!(f.probe.lookups.borrow().is_empty());
        })
        .await;
}

#[tokio::test]
async fn inherits_current_path_and_explicit_bypass_permission_uses_target_defaults_and_source_parentage()
 {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(false).await;
            let (entered, release) = f.hold_catalog(false);
            f.request("agent=\"test\" model=\"test-model\"");
            timeout(BUDGET, entered).await.unwrap().unwrap();
            f.change_project().await;
            release.send(()).unwrap();
            f.drain().await;
            assert_eq!(
                *f.probe.lookups.borrow(),
                [("test".to_owned(), "local".to_owned())]
            );
            assert_eq!(*f.probe.actions.borrow(), ["start", "notice", "reply"]);
            let admissions = f.probe.admissions.borrow();
            let [admission] = admissions.as_slice() else {
                panic!("expected one child admission")
            };
            assert_eq!(admission["parentChatId"], SOURCE);
            assert_eq!(admission["chatId"], CHILD);
            assert_eq!(admission["projectPath"], "/synthetic/current");
            assert_eq!(admission["command"], "Synthetic child task");
            assert_eq!(
                admission["selection"]["permissionMode"],
                "bypassPermissions"
            );
            assert_eq!(admission["selection"]["thinkingMode"], "high");
            assert_eq!(admission["selection"]["apiProviderId"], Value::Null);
            assert_eq!(
                admission["selection"]["agentSettings"],
                json!(create_empty_agent_settings("test"))
            );
            assert_eq!(f.probe.gates_opened.get(), 1);
            f.assert_outcome(json!({"status": "accepted", "chatId": CHILD}));
        })
        .await;
}

#[tokio::test]
async fn discovers_the_inherited_remote_catalog_and_carries_the_executor_into_child_admission() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(true).await;
            f.request("agent=\"test\" model=\"test-model\"");
            f.drain().await;
            assert_eq!(
                *f.probe.lookups.borrow(),
                [("test".to_owned(), REMOTE.to_owned())]
            );
            let admissions = f.probe.admissions.borrow();
            let [admission] = admissions.as_slice() else {
                panic!("expected one child admission")
            };
            assert_eq!(admission["executorId"], REMOTE);
            assert_eq!(admission["parentChatId"], SOURCE);
        })
        .await;
}

#[tokio::test]
async fn inherits_the_latest_locked_configuration_after_catalog_discovery() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(false).await;
            let (entered, release) = f.hold_catalog(false);
            f.request("");
            timeout(BUDGET, entered).await.unwrap().unwrap();
            let current: garcon_contract::agent_integration::AgentSettingsEnvelope =
                serde_json::from_value(
                    json!({"ownerId": "test", "schemaVersion": 1, "values": {"current": true}}),
                )
                .unwrap();
            f.change_project().await;
            f.probe
                .registry
                .update_chat(
                    SOURCE,
                    ChatRegistryPatch {
                        model: Some("current-model".into()),
                        permission_mode: Some(PermissionMode::Default),
                        thinking_mode: Some(ThinkingMode::High),
                        agent_settings_by_id: Some(
                            [("test".into(), current.clone())].into_iter().collect(),
                        ),
                        ..Default::default()
                    },
                )
                .unwrap();
            release.send(()).unwrap();
            f.drain().await;
            let admissions = f.probe.admissions.borrow();
            let [admission] = admissions.as_slice() else {
                panic!("expected one child admission")
            };
            assert_eq!(admission["agentId"], "test");
            assert_eq!(admission["projectPath"], "/synthetic/current");
            assert_eq!(admission["selection"]["model"], "current-model");
            assert_eq!(admission["selection"]["permissionMode"], "default");
            assert_eq!(admission["selection"]["thinkingMode"], "high");
            assert_eq!(admission["selection"]["agentSettings"], json!(current));
        })
        .await;
}

#[tokio::test]
async fn rediscovers_a_changed_parent_agent_outside_locks() {
    LocalSet::new()
        .run_until(async {
            for stale_lookup_fails in [false, true] {
                let f = Fixture::open(false).await;
                f.probe.check_discovery_locks.set(true);
                let (entered, release) = f.hold_catalog(stale_lookup_fails);
                f.request("");
                timeout(BUDGET, entered).await.unwrap().unwrap();
                f.probe
                    .registry
                    .update_chat(
                        SOURCE,
                        ChatRegistryPatch {
                            agent_id: Some("successor".into()),
                            ..Default::default()
                        },
                    )
                    .unwrap();
                release.send(()).unwrap();
                f.drain().await;
                assert_eq!(
                    *f.probe.lookups.borrow(),
                    ["test", "successor"].map(|agent| (agent.to_owned(), "local".to_owned()))
                );
                let admissions = f.probe.admissions.borrow();
                let [admission] = admissions.as_slice() else {
                    panic!("expected one child admission")
                };
                assert_eq!(admission["chatId"], CHILD);
                assert_eq!(admission["agentId"], "successor");
                assert_eq!(admission["selection"]["thinkingMode"], "none");
                f.assert_outcome(json!({"status": "accepted", "chatId": CHILD}));
            }
        })
        .await;
}

#[tokio::test]
async fn bounds_rediscovery_under_repeated_ownership_changes_without_admitting_a_child() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::open(false).await;
            f.probe.change_agent_each_discovery.set(true);
            f.request("");
            f.drain().await;
            assert_eq!(
                *f.probe.lookups.borrow(),
                ["test", "test-next", "test-next-next"]
                    .map(|agent| (agent.to_owned(), "local".to_owned()))
            );
            f.assert_rejected_before_admission("action-failed");
            assert!(!f.probe.registry.has_chat(CHILD));
        })
        .await;
}

#[tokio::test]
async fn rejects_invalid_selection_or_discovery_before_child_admission() {
    LocalSet::new()
        .run_until(async {
            for (reason, attributes) in [
                (
                    "unsupported-permission-mode",
                    "agent=\"test\" model=\"test-model\"",
                ),
                (
                    "unsupported-reasoning-effort",
                    "agent=\"test\" model=\"test-model\" reasoning-effort=\"invalid\"",
                ),
                ("unknown-model", "agent=\"test\" model=\"missing\""),
                ("unsupported-agent", "agent=\"test\" model=\"test-model\""),
                ("action-failed", "agent=\"test\" model=\"test-model\""),
            ] {
                let f = Fixture::open(false).await;
                match reason {
                    "unsupported-permission-mode" => {
                        f.probe
                            .entry
                            .borrow_mut()
                            .as_mut()
                            .unwrap()
                            .supported_permission_modes = vec![PermissionMode::Default]
                    }
                    "unsupported-agent" => *f.probe.entry.borrow_mut() = None,
                    "action-failed" => f.probe.discover_error.set(true),
                    _ => {}
                }
                f.request(attributes);
                f.drain().await;
                f.assert_rejected_before_admission(reason);
                assert!(!f.probe.registry.has_chat(CHILD));
            }
        })
        .await;
}

async fn atomic_failure(f: &Fixture, renamed: bool) -> Box<dyn Error> {
    let directory = f.root.path().join("occupied");
    tokio::fs::create_dir(&directory).await.unwrap();
    let error = JsonFileStore::default()
        .write_file_atomic(&directory, b"{}", FileAccess::ProcessDefault)
        .await
        .unwrap_err();
    let WriteFileError::Atomic(mut error) = error else {
        panic!("expected an atomic rename failure: {error:?}")
    };
    assert!(!error.renamed);
    error.renamed = renamed;
    Box::new(error)
}

#[tokio::test]
async fn preserves_admission_failure_precedence_and_retained_child_outcomes() {
    LocalSet::new()
        .run_until(async {
            let domain = |code| DomainError::new(code, "Synthetic refusal", 409, false);
            let unknown = || json!({"status": "outcome-unknown", "chatId": CHILD});
            let rejected = |reason| json!({"status": "rejected", "reason": reason});
            let preamble =
                |reason| json!({"status": "preamble-rejected", "reason": reason, "chatId": CHILD});
            for (case, retained, outcome) in [
                ("ordinary", false, rejected("action-failed")),
                ("ordinary", true, unknown()),
                ("aggregate", false, unknown()),
                ("before-rename", false, rejected("action-failed")),
                ("after-rename", false, unknown()),
                ("slash", true, preamble("slash-command-blocked")),
                ("composition", true, preamble("composition-invalid")),
                ("slash", false, rejected("action-failed")),
                ("compensated", true, rejected("unsupported-agent")),
            ] {
                let f = Fixture::open(false).await;
                let error: Box<dyn Error> = match case {
                    "ordinary" => "Synthetic start failure".into(),
                    "aggregate" => ExecutionAggregateError {
                        primary: Rc::new("Synthetic start failure".into()),
                        secondary: "Synthetic rollback failure".into(),
                        message: "Synthetic aggregate".into(),
                    }
                    .into(),
                    "before-rename" | "after-rename" => {
                        atomic_failure(&f, case == "after-rename").await
                    }
                    "slash" => domain(ErrorCode::PREAMBLE_SLASH_COMMAND_BLOCKED).into(),
                    "composition" => {
                        domain(ErrorCode::PREAMBLE_SELECTION_COMPOSITION_INVALID).into()
                    }
                    "compensated" => {
                        AgentStartCompensatedError(domain(ErrorCode::UNSUPPORTED_AGENT).into())
                            .into()
                    }
                    _ => unreachable!(),
                };
                f.probe.failure.set(Some((retained, error)));
                f.request("agent=\"test\" model=\"test-model\"");
                f.drain().await;
                assert_eq!(*f.probe.actions.borrow(), ["start", "notice", "reply"]);
                assert_eq!(f.probe.gates_opened.get(), 0);
                assert_eq!(f.probe.registry.has_chat(CHILD), retained);
                f.assert_outcome(outcome);
            }
        })
        .await;
}

#[tokio::test]
async fn reports_an_unavailable_inherited_project_without_creating_a_child() {
    LocalSet::new()
        .run_until(async {
            for reason in [
                ProjectUnavailableReason::NotFound,
                ProjectUnavailableReason::NotADirectory,
                ProjectUnavailableReason::OutsideBase,
                ProjectUnavailableReason::PermissionDenied,
            ] {
                let f = Fixture::open(false).await;
                f.probe.unavailable.set(Some(reason));
                f.request("agent=\"test\" model=\"test-model\"");
                f.drain().await;
                assert_eq!(*f.probe.actions.borrow(), ["start", "notice", "reply"]);
                f.assert_outcome(json!({"status": "rejected", "reason": "project-unavailable"}));
                assert!(!f.probe.registry.has_chat(CHILD));
            }
        })
        .await;
}
