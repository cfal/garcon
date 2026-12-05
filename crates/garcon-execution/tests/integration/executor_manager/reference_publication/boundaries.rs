use std::io;

use garcon_base::json_file_store::testing::{fail_directory_sync, hold_rename};
use garcon_chats::{
    agent_ownership_journal::{
        AgentOwnershipJournal, DecideHandoff, OwnershipAgent, OwnershipAgentDirectory,
        OwnershipJournalOptions, OwnershipLedger,
    },
    agent_ownership_journal_format::{
        HandoffSource, ResolvedAgentHandoffTarget, TranscriptWatermark,
    },
};
use garcon_contract::{
    agent_integration::AgentSettingsEnvelope,
    chat_modes::{PermissionMode, ThinkingMode},
    project_resolution::ProjectResolution,
};
use garcon_execution::{
    chat_execution_control_repository::InMemoryChatExecutionControlRepository,
    chat_execution_coordinator::ChatExecutionStartup,
    executor_config_guards::executor_config_guards,
};
use garcon_interface::resources::ExecutorResult;
use garcon_js::ManualClock;
use garcon_stores::{
    preambles::{
        project_path_service::{ProjectInspectOptions, ProjectInspector},
        service::PreambleService,
        store::PreambleStore,
    },
    scheduled_prompts::store::{ScheduledPromptStore, ScheduledPromptStoreOptions},
    settings::{LocalSettingsStore, LocalSettingsStoreOptions},
    snippets::{short_name_coordinator::SnippetShortNameCoordinator, store::SnippetStore},
};
use serde_json::json;

use super::*;

const UNKNOWN: &str = "44444444-4444-4444-8444-444444444444";
const FOREIGN: &str = "55555555-5555-4555-8555-555555555555";
const OWNERSHIP_FILE: &str = "agent-ownership-journal.json";
const PROJECT: &str = "/workspace/project";

struct Agents;

impl OwnershipAgentDirectory for Agents {
    fn get(&self, _: &str, _: Option<&str>) -> Option<OwnershipAgent> {
        None
    }
}

struct Ledger;

#[async_trait(?Send)]
impl OwnershipLedger for Ledger {
    async fn delete_chat(&self, chat: &str) -> ExecutorResult<()> {
        assert_eq!(chat, CHAT);
        Ok(())
    }
}

async fn journal(
    root: &Path,
    manager: &Rc<ExecutorManager>,
    chats: Rc<ChatRegistry>,
) -> Rc<AgentOwnershipJournal> {
    let configured = Rc::downgrade(manager);
    AgentOwnershipJournal::open(
        root,
        chats,
        Rc::new(Agents),
        Rc::new(Ledger),
        Rc::new(move |id| {
            configured
                .upgrade()
                .is_some_and(|manager| manager.config.require(id).is_ok())
        }),
        OwnershipJournalOptions {
            retain_executor_references: Some(manager.retain_references()),
            ..Default::default()
        },
    )
    .await
    .unwrap()
}

fn guards(
    manager: &ExecutorManager,
    chats: Rc<ChatRegistry>,
    journal: Rc<AgentOwnershipJournal>,
    active: Rc<Cell<bool>>,
) {
    let execution = ChatExecutionStartup::new(
        Rc::new(InMemoryChatExecutionControlRepository::new(
            "synthetic-controller".into(),
        )),
        move |id| id == CHAT && active.get(),
        || "synthetic-execution".into(),
    );
    manager.set_guards(executor_config_guards(chats, execution.queries(), journal));
}

fn agent_settings() -> AgentSettingsEnvelope {
    AgentSettingsEnvelope {
        owner_id: "test".into(),
        schema_version: 1,
        values: json!({}).into(),
    }
}

fn handoff(root: &Path, chats: &ChatRegistry, target: &str) -> DecideHandoff {
    let source = chats.get_chat(CHAT).unwrap();
    DecideHandoff {
        operation_id: "synthetic-handoff".into(),
        client_request_id: "synthetic-request".into(),
        submitted_target_hash: "b".repeat(64),
        chat_id: CHAT.into(),
        source: HandoffSource {
            executor_id: source.executor_id.clone(),
            agent_id: source.agent_id.clone(),
            agent_ownership_epoch: source.agent_ownership_epoch.clone(),
        },
        target: ResolvedAgentHandoffTarget {
            executor_id: OptionalNullable::some(target.into()),
            project_path: Some(root.to_str().unwrap().into()),
            agent_id: "test".into(),
            model: "synthetic-model".into(),
            api_provider_id: None,
            model_endpoint_id: None,
            model_protocol: None,
            permission_mode: PermissionMode::Default,
            thinking_mode: ThinkingMode::None,
            agent_settings: agent_settings(),
        },
        target_agent_ownership_epoch: "synthetic-destination".into(),
        watermark: TranscriptWatermark {
            view_id: "synthetic-view".into(),
            ordinal: 0,
        },
    }
}

#[tokio::test]
async fn saved_chats_do_not_prevent_executor_removal_but_active_execution_does() {
    LocalSet::new()
        .run_until(async {
            let (root, manager, _) = fixture().await;
            let chats = registry(root.path(), &manager, Rc::new(Writer::default())).await;
            chats.add_chat(chat(root.path(), Some(ID))).unwrap();
            chats.flush().await.unwrap();
            let ownership = journal(root.path(), &manager, chats.clone()).await;
            let active = Rc::new(Cell::new(true));
            guards(&manager, chats.clone(), ownership.clone(), active.clone());
            assert_removal_blocked(&manager).await;
            active.set(false);
            manager.remove(ID.into(), None).await.unwrap();
            assert_eq!(
                chats.get_chat(CHAT).unwrap().executor_id.as_deref(),
                Some(ID)
            );
            assert!(!manager.is_ready(ID));
            assert!(manager.require_executor(ID).is_err());
            ownership.drain().await;
            chats.drain().await;
            manager.dispose().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn deletion_without_provider_references_retains_the_source_during_registry_removal() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(15), async {
            let (root, manager, _) = fixture().await;
            let chats = registry(root.path(), &manager, Rc::new(Writer::default())).await;
            chats.add_chat(chat(root.path(), Some(ID))).unwrap();
            chats.flush().await.unwrap();
            let ownership = journal(root.path(), &manager, chats.clone()).await;
            guards(&manager, chats.clone(), ownership.clone(), Rc::default());
            let mut gate = hold_rename(&root.path().join("chats.json"), 0);
            let deleting = tokio::task::spawn_local({
                let ownership = ownership.clone();
                async move { ownership.delete(CHAT).await }
            });
            (&mut gate.entered).await.unwrap();
            assert!(chats.get_chat(CHAT).is_none());
            assert!(!ownership.references_executor(ID));
            assert_removal_blocked(&manager).await;
            gate.release.send(Ok(())).unwrap();
            deleting.await.unwrap().unwrap();
            ownership.wait_for_provider_cleanup().await;
            manager.remove(ID.into(), None).await.unwrap();
            ownership.drain().await;
            chats.drain().await;
            manager.dispose().await.unwrap();
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn deletion_inherits_an_unknown_persisted_executor_with_or_without_provider_references() {
    LocalSet::new()
        .run_until(async {
            for with_settings in [false, true] {
                let (root, manager, _) = fixture().await;
                let initial = ChatRegistry::open(root.path()).await.unwrap();
                let mut input = chat(root.path(), Some(UNKNOWN));
                if with_settings {
                    input
                        .entry
                        .agent_settings_by_id
                        .insert("test".into(), agent_settings());
                }
                initial.add_chat(input).unwrap();
                initial.flush().await.unwrap();
                initial.drain().await;
                let chats = registry(root.path(), &manager, Rc::new(Writer::default())).await;
                let ownership = journal(root.path(), &manager, chats.clone()).await;
                ownership.delete(CHAT).await.unwrap();
                ownership.wait_for_provider_cleanup().await;
                assert!(chats.get_chat(CHAT).is_none());
                let persisted = ChatRegistry::open(root.path()).await.unwrap();
                assert!(persisted.get_chat(CHAT).is_none());
                persisted.drain().await;
                ownership.drain().await;
                chats.drain().await;
                manager.dispose().await.unwrap();
            }
        })
        .await;
}

#[tokio::test]
async fn handoff_inherits_the_persisted_source_executor_but_validates_the_new_target() {
    LocalSet::new()
        .run_until(async {
            let (root, manager, _) = fixture().await;
            let initial = ChatRegistry::open(root.path()).await.unwrap();
            initial.add_chat(chat(root.path(), Some(UNKNOWN))).unwrap();
            initial.flush().await.unwrap();
            initial.drain().await;
            let chats = registry(root.path(), &manager, Rc::new(Writer::default())).await;
            let ownership = journal(root.path(), &manager, chats.clone()).await;
            let error = ownership
                .decide_handoff(handoff(root.path(), &chats, FOREIGN))
                .await
                .unwrap_err();
            assert_eq!(
                as_domain_error(error.as_ref()).unwrap().code,
                ErrorCode::EXECUTOR_NOT_FOUND
            );
            ownership
                .decide_handoff(handoff(root.path(), &chats, ID))
                .await
                .unwrap();
            assert!(ownership.references_executor(UNKNOWN));
            assert!(ownership.references_executor(ID));
            ownership.drain().await;
            chats.drain().await;
            manager.dispose().await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn a_rejected_handoff_save_releases_its_reference_reservation() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(15), async {
            let (root, manager, _) = fixture().await;
            let chats = registry(root.path(), &manager, Rc::new(Writer::default())).await;
            chats.add_chat(chat(root.path(), None)).unwrap();
            chats.flush().await.unwrap();
            let ownership = journal(root.path(), &manager, chats.clone()).await;
            guards(&manager, chats.clone(), ownership.clone(), Rc::default());
            let mut gate = hold_rename(&root.path().join(OWNERSHIP_FILE), 0);
            let decision = handoff(root.path(), &chats, ID);
            let publishing = tokio::task::spawn_local({
                let ownership = ownership.clone();
                async move { ownership.decide_handoff(decision).await }
            });
            (&mut gate.entered).await.unwrap();
            assert_removal_blocked(&manager).await;
            gate.release
                .send(Err(io::Error::other("Synthetic handoff rejection")))
                .unwrap();
            assert!(
                publishing
                    .await
                    .unwrap()
                    .unwrap_err()
                    .to_string()
                    .contains("Synthetic handoff rejection")
            );
            assert!(!ownership.has_pending(CHAT));
            assert!(!ownership.blocks_executor_removal(ID));
            manager.remove(ID.into(), None).await.unwrap();
            ownership.drain().await;
            chats.drain().await;
            manager.dispose().await.unwrap();
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn an_uncertain_ownership_decision_fences_executor_removal_during_its_durable_retry() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(15), async {
            let (root, manager, _) = fixture().await;
            let chats = registry(root.path(), &manager, Rc::new(Writer::default())).await;
            chats.add_chat(chat(root.path(), None)).unwrap();
            chats.flush().await.unwrap();
            let ownership = journal(root.path(), &manager, chats.clone()).await;
            guards(&manager, chats.clone(), ownership.clone(), Rc::default());
            let mut first = hold_rename(&root.path().join(OWNERSHIP_FILE), 0);
            let decision = handoff(root.path(), &chats, ID);
            let publishing = tokio::task::spawn_local({
                let ownership = ownership.clone();
                async move { ownership.decide_handoff(decision).await }
            });
            (&mut first.entered).await.unwrap();
            assert_removal_blocked(&manager).await;
            let mut retry = hold_rename(&root.path().join(OWNERSHIP_FILE), 0);
            let failure = fail_directory_sync(root.path());
            first.release.send(Ok(())).unwrap();
            (&mut retry.entered).await.unwrap();
            drop(failure);
            assert!(!ownership.has_pending(CHAT));
            assert!(ownership.blocks_executor_removal(ID));
            assert_removal_blocked(&manager).await;
            retry.release.send(Ok(())).unwrap();
            publishing.await.unwrap().unwrap();
            assert!(ownership.has_pending(CHAT));
            assert_removal_blocked(&manager).await;
            ownership.drain().await;
            chats.drain().await;
            manager.dispose().await.unwrap();
        }))
        .await
        .unwrap();
}

struct ResolvedProject;

#[async_trait(?Send)]
impl ProjectInspector for ResolvedProject {
    async fn inspect(
        &self,
        path: String,
        executor: OptionalNullable<String>,
        _: Option<ProjectInspectOptions>,
    ) -> ExecutorResult<ProjectResolution> {
        assert_eq!(path, PROJECT);
        assert_eq!(executor.as_deref(), Some(ID));
        Ok(ProjectResolution::Available {
            effective_project_key: path,
        })
    }
}

#[derive(Clone, Copy, Debug)]
enum Catalog {
    Settings,
    Preambles,
    Schedule,
}

impl Catalog {
    const ALL: [Self; 3] = [Self::Settings, Self::Preambles, Self::Schedule];

    fn filename(self) -> &'static str {
        match self {
            Self::Settings => "project-settings.json",
            Self::Preambles => "preambles.json",
            Self::Schedule => "scheduled-prompts.json",
        }
    }

    async fn publish(self, root: &Path, manager: &ExecutorManager) -> ExecutorResult<()> {
        let root = root.to_str().unwrap();
        let retain = manager.retain_references();
        let clock = Rc::new(ManualClock::new(1_000));
        match self {
            Self::Settings => {
                let store = LocalSettingsStore::open(
                    root,
                    LocalSettingsStoreOptions {
                        retain_executor_references: Some(retain),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
                let patch = json!({"promptRefinement":{
                    "executorId":ID, "agentId":"test", "model":"synthetic-model",
                }});
                store.set_ui_settings(patch.as_object().unwrap()).await?;
            }
            Self::Preambles => {
                let store = PreambleStore::open(root).await.unwrap();
                let service = Rc::new(PreambleService {
                    short_names: Rc::new(SnippetShortNameCoordinator::new(
                        SnippetStore::open(root).await.unwrap(),
                        store.clone(),
                    )),
                    store,
                    clock,
                    retain,
                    inspect_project: Rc::new(ResolvedProject),
                    new_id: Rc::new(|| "22222222-2222-4222-8222-222222222222".into()),
                    on_invalidated: Rc::new(|_| {}),
                });
                service.create(0, &json!({
                    "title":"Synthetic preamble", "content":"Synthetic content", "enabled":true,
                    "scope":{"type":"project-paths","rules":[{
                        "executorId":ID, "projectPath":PROJECT, "includeNested":false,
                    }]},
                })).await?;
            }
            Self::Schedule => {
                let store = ScheduledPromptStore::new(
                    root,
                    ScheduledPromptStoreOptions {
                        retain_executor_references: Some(retain),
                        ..Default::default()
                    },
                    clock,
                );
                store.init().await.unwrap();
                let prompt = serde_json::from_value(json!({
                    "id":"33333333-3333-4333-8333-333333333333",
                    "enabled":true, "prompt":"Synthetic prompt",
                    "schedule":{"type":"once","nextRunAt":"2099-01-01T00:00:00.000Z"},
                    "target":{
                        "type":"new-chat", "executorId":ID, "agentId":"test",
                        "model":"synthetic-model", "projectPath":PROJECT, "permissionMode":"default",
                        "thinkingMode":"none", "agentSettingsById":{}, "tags":[],
                        "preambleChoice":{"mode":"defaults"},
                    },
                    "createdAt":"2026-01-01T00:00:00.000Z", "updatedAt":"2026-01-01T00:00:00.000Z",
                })).unwrap();
                store.create(prompt, store.revision()).await?;
            }
        }
        Ok(())
    }
}

#[tokio::test]
async fn catalog_publication_retains_the_executor_only_until_the_write_settles() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(30), async {
            for (catalog, outcome) in Catalog::ALL.into_iter().flat_map(|catalog| {
                [Outcome::Confirmed, Outcome::Rejected, Outcome::Uncertain]
                    .into_iter()
                    .map(move |outcome| (catalog, outcome))
            }) {
                let (root, manager, _) = fixture().await;
                let path = root.path().join(catalog.filename());
                let mut gate = hold_rename(&path, 0);
                let writing = tokio::task::spawn_local({
                    let manager = manager.clone();
                    let root = root.path().to_owned();
                    async move { catalog.publish(&root, &manager).await }
                });
                tokio::pin!(writing);
                tokio::select! {
                    entered = &mut gate.entered => entered.unwrap(),
                    early = &mut writing => panic!("{catalog:?} settled before rename: {early:?}"),
                }
                assert_removal_blocked(&manager).await;
                let failure =
                    matches!(outcome, Outcome::Uncertain).then(|| fail_directory_sync(root.path()));
                let result = if matches!(outcome, Outcome::Rejected) {
                    Err(io::Error::other("Synthetic rejection"))
                } else {
                    Ok(())
                };
                gate.release.send(result).unwrap();
                let result = writing.await.unwrap();
                assert_eq!(
                    result.is_ok(),
                    matches!(outcome, Outcome::Confirmed),
                    "{catalog:?}: {result:?}"
                );
                drop(failure);
                assert_eq!(
                    path.exists(),
                    !matches!(outcome, Outcome::Rejected),
                    "{catalog:?}"
                );
                manager.remove(ID.into(), None).await.unwrap();
                manager.dispose().await.unwrap();
            }
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn publication_cannot_start_once_removal_owns_the_executor() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(15), async {
            let (root, manager, _) = fixture().await;
            let chats = registry(root.path(), &manager, Rc::new(Writer::default())).await;
            chats.add_chat(chat(root.path(), None)).unwrap();
            chats.flush().await.unwrap();
            let ownership = journal(root.path(), &manager, chats.clone()).await;
            guards(&manager, chats.clone(), ownership.clone(), Rc::default());
            let mut gate = hold_rename(&root.path().join("executors.json"), 0);
            let deleting = manager.remove(ID.into(), None);
            (&mut gate.entered).await.unwrap();
            let assert_refused = async |expected| {
                for catalog in Catalog::ALL {
                    let error = catalog.publish(root.path(), &manager).await.unwrap_err();
                    assert_eq!(
                        as_domain_error(error.as_ref()).unwrap().code,
                        expected,
                        "{catalog:?}"
                    );
                    assert!(!root.path().join(catalog.filename()).exists());
                }
                let error = ownership
                    .decide_handoff(handoff(root.path(), &chats, ID))
                    .await
                    .unwrap_err();
                assert_eq!(as_domain_error(error.as_ref()).unwrap().code, expected);
                assert!(!root.path().join(OWNERSHIP_FILE).exists());
            };
            assert_refused(ErrorCode::EXECUTOR_IN_USE).await;
            gate.release.send(Ok(())).unwrap();
            deleting.await.unwrap();
            assert_refused(ErrorCode::EXECUTOR_NOT_FOUND).await;
            ownership.drain().await;
            chats.drain().await;
            manager.dispose().await.unwrap();
        }))
        .await
        .unwrap();
}
