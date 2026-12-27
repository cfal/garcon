use std::{io, path::Path, rc::Rc, time::Duration};

use garcon_base::{
    json_file_store::testing::{fail_directory_sync, hold_rename},
    reference_retention::RetainReferences,
};
use garcon_chats::{
    agent_ownership_journal::{
        AgentOwnershipJournal, DecideHandoff, OwnershipAgent, OwnershipAgentDirectory,
        OwnershipJournalOptions, OwnershipLedger,
    },
    agent_ownership_journal_format::{
        HandoffSource, ResolvedAgentHandoffTarget, TranscriptWatermark,
    },
    store::{
        ChatRegistry, ChatRegistryOptions, ChatRegistryPatch, ChatRemovalReason,
        NewChatRegistryEntry, RegistryDurability, RegistryError,
    },
};
use garcon_contract::{
    agent_integration::AgentSettingsEnvelope,
    api_providers::{ApiProtocol, ApiProviderTemplateId, ModelDiscoveryKind},
    chat_id::parse_chat_id,
    chat_modes::{PermissionMode, ThinkingMode},
    error_codes::ErrorCode,
    preambles::ChatPreambleSelection,
    scheduled_prompts::normalize_scheduled_prompt,
    trimmed_string::NonEmptyTrimmedString,
};
use garcon_execution::types::ExecutionOperationResult as Result;
use garcon_interface::domain_error::as_domain_error;
use garcon_js::{OptionalNullable, SystemClock};
use garcon_stores::{
    api_providers::store::{ApiProviderStore, CreateApiProviderInput, StoredApiProvider},
    scheduled_prompts::store::{ScheduledPromptStore, ScheduledPromptStoreOptions},
    settings::{SettingsStore, SettingsStoreOptions},
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::{task::LocalSet, time::timeout};

const CHAT: &str = "1767225600000000";
const AT: &str = "2026-01-01T00:00:00.000Z";
const WAIT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy)]
enum Owner {
    Settings,
    Schedule,
    Handoff,
    Chat,
}

impl Owner {
    const ALL: [Self; 4] = [Self::Settings, Self::Schedule, Self::Handoff, Self::Chat];

    fn file(self) -> &'static str {
        match self {
            Self::Settings => "project-settings.json",
            Self::Schedule => "scheduled-prompts.json",
            Self::Handoff => "agent-ownership-journal.json",
            Self::Chat => "chats.json",
        }
    }
}

struct NoNativeSessions;

impl OwnershipAgentDirectory for NoNativeSessions {
    fn get(&self, _: &str, _: Option<&str>) -> Option<OwnershipAgent> {
        None
    }
}

#[async_trait::async_trait(?Send)]
impl OwnershipLedger for NoNativeSessions {
    async fn delete_chat(&self, _: &str) -> Result<()> {
        panic!("provider reference tests do not delete transcripts")
    }
}

struct Fixture {
    root: TempDir,
    store: Rc<ApiProviderStore>,
    provider: StoredApiProvider,
    chats: Rc<ChatRegistry>,
    settings: Rc<SettingsStore>,
    schedules: Rc<ScheduledPromptStore>,
    journal: Rc<AgentOwnershipJournal>,
}

impl Fixture {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().to_str().unwrap();
        let store = ApiProviderStore::open(dir, Rc::new(SystemClock))
            .await
            .unwrap();
        let provider = store
            .create_api_provider(CreateApiProviderInput {
                proxy: Default::default(),
                template_id: ApiProviderTemplateId::Custom,
                label: "Synthetic".into(),
                protocol: ApiProtocol::OpenAiCompatible,
                base_url: "http://localhost:1234/v1".into(),
                api_key: None,
                capabilities: None,
                default_model: "synthetic-model".into(),
                models: Vec::new(),
                supports_images: false,
                model_discovery: ModelDiscoveryKind::None,
            })
            .await
            .unwrap();
        let retain: RetainReferences = Rc::new({
            let store = store.clone();
            move |next, current| Ok(store.retain_references(next, current)?)
        });
        let chats = ChatRegistry::open_with_options(
            root.path(),
            ChatRegistryOptions {
                save_delay: Duration::from_secs(60),
                retain_provider_references: Some(retain.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        chats.add_chat(new_chat(CHAT, root.path())).unwrap();
        chats.flush().await.unwrap();
        let settings = SettingsStore::open(
            dir,
            SettingsStoreOptions {
                retain_provider_references: Some(retain.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let schedules = Rc::new(ScheduledPromptStore::new(
            dir,
            ScheduledPromptStoreOptions {
                retain_provider_references: Some(retain.clone()),
                ..Default::default()
            },
            Rc::new(SystemClock),
        ));
        schedules.init().await.unwrap();
        let journal = AgentOwnershipJournal::open(
            root.path(),
            chats.clone(),
            Rc::new(NoNativeSessions),
            Rc::new(NoNativeSessions),
            Rc::new(|_| true),
            OwnershipJournalOptions {
                retain_provider_references: Some(retain),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        Self {
            root,
            store,
            provider,
            chats,
            settings,
            schedules,
            journal,
        }
    }

    async fn publish(&self, owner: Owner) -> Result<Option<RegistryDurability>> {
        let selection = json!({
            "agentId":"test","model":"synthetic-model","apiProviderId":self.provider.id,
            "modelEndpointId":self.provider.endpoints[0].id,"modelProtocol":"openai-compatible",
        });
        match owner {
            Owner::Settings => {
                self.update_settings(json!({"chatTitle":selection})).await?;
            }
            Owner::Schedule => {
                let mut target = json!({
                    "type":"new-chat","projectPath":self.root.path(),"permissionMode":"default",
                    "thinkingMode":"none","agentSettingsById":{},"tags":[],"preambleChoice":{"mode":"defaults"},
                });
                target
                    .as_object_mut()
                    .unwrap()
                    .extend(selection.as_object().unwrap().clone());
                let prompt = normalize_scheduled_prompt(&json!({
                    "id":"33333333-3333-4333-8333-333333333333","prompt":"Synthetic prompt",
                    "schedule":{"type":"once","nextRunAt":"2099-01-01T00:00:00.000Z"},
                    "target":target,"createdAt":AT,"updatedAt":AT,
                }))
                .unwrap();
                self.schedules
                    .create(prompt, self.schedules.revision())
                    .await?;
            }
            Owner::Handoff => {
                self.journal
                    .decide_handoff(DecideHandoff {
                        operation_id: "synthetic-operation".into(),
                        client_request_id: "synthetic-request".into(),
                        submitted_target_hash: "a".repeat(64),
                        chat_id: CHAT.into(),
                        source: HandoffSource {
                            executor_id: OptionalNullable::ABSENT,
                            agent_id: "test".into(),
                            agent_ownership_epoch: self
                                .chats
                                .get_chat(CHAT)
                                .unwrap()
                                .agent_ownership_epoch,
                        },
                        target: ResolvedAgentHandoffTarget {
                            executor_id: OptionalNullable::ABSENT,
                            project_path: Some(self.root.path().to_str().unwrap().into()),
                            agent_id: "test".into(),
                            model: "synthetic-model".into(),
                            api_provider_id: NonEmptyTrimmedString::new(self.provider.id.clone()),
                            model_endpoint_id: NonEmptyTrimmedString::new(
                                self.provider.endpoints[0].id.clone(),
                            ),
                            model_protocol: Some(ApiProtocol::OpenAiCompatible),
                            permission_mode: PermissionMode::Default,
                            thinking_mode: ThinkingMode::None,
                            agent_settings: AgentSettingsEnvelope {
                                owner_id: "test".into(),
                                schema_version: 1,
                                values: json!({}).into(),
                            },
                        },
                        target_agent_ownership_epoch: "synthetic-destination".into(),
                        watermark: TranscriptWatermark {
                            view_id: "synthetic-view".into(),
                            ordinal: 0,
                        },
                    })
                    .await?;
            }
            Owner::Chat => {
                let result = self
                    .chats
                    .update_chat_phased(
                        CHAT,
                        ChatRegistryPatch {
                            api_provider_id: Some(NonEmptyTrimmedString::new(
                                self.provider.id.clone(),
                            )),
                            model_endpoint_id: Some(NonEmptyTrimmedString::new(
                                self.provider.endpoints[0].id.clone(),
                            )),
                            model_protocol: Some(Some(ApiProtocol::OpenAiCompatible)),
                            ..Default::default()
                        },
                    )
                    .await?
                    .unwrap();
                return Ok(Some(result.durability));
            }
        }
        Ok(None)
    }

    async fn update_settings(&self, patch: Value) -> Result<()> {
        self.settings
            .set_ui_settings(patch.as_object().unwrap())
            .await?;
        Ok(())
    }

    async fn remove(&self) -> Result<()> {
        let chats = self.chats.clone();
        let settings = self.settings.clone();
        let schedules = self.schedules.clone();
        let journal = self.journal.clone();
        Ok(self
            .store
            .delete_api_provider(
                self.provider.id.clone(),
                self.provider.revision,
                move |id| {
                    Ok(chats.references_api_provider(id)
                        || settings.references_api_provider(id)
                        || schedules.references_api_provider(id)
                        || journal.references_api_provider(id))
                },
            )
            .await?)
    }

    async fn in_use(&self) {
        assert_code(
            self.remove().await.unwrap_err().as_ref(),
            ErrorCode::API_PROVIDER_IN_USE,
        );
    }
}

fn new_chat(id: &str, path: &Path) -> NewChatRegistryEntry {
    NewChatRegistryEntry::new(
        parse_chat_id(&json!(id)).unwrap(),
        "test".into(),
        "synthetic-model".into(),
        path.to_str().unwrap().into(),
        ChatPreambleSelection {
            revision: 0,
            ordered_preamble_ids: Vec::new(),
        },
    )
}

fn assert_code(error: &(dyn std::error::Error + 'static), code: ErrorCode) {
    assert_eq!(
        as_domain_error(error)
            .unwrap_or_else(|| panic!("{error}"))
            .code,
        code
    );
}

#[tokio::test]
async fn profile_deletion_rejects_pending_and_committed_s_references() {
    LocalSet::new()
        .run_until(async {
            for owner in Owner::ALL {
                let f = Fixture::new().await;
                let gate = hold_rename(&f.root.path().join(owner.file()), 0);
                timeout(WAIT, async {
                    let (result, ()) = tokio::join!(f.publish(owner), async {
                        gate.entered.await.unwrap();
                        f.in_use().await;
                        gate.release.send(Ok(())).unwrap();
                    });
                    result.unwrap();
                    f.in_use().await;
                })
                .await
                .unwrap();
            }
        })
        .await;
}

#[tokio::test]
async fn deletion_fences_a_new_s_reference_before_it_becomes_durable() {
    LocalSet::new()
        .run_until(async {
            for owner in Owner::ALL {
                let f = Fixture::new().await;
                let gate = hold_rename(&f.root.path().join("api-providers.json"), 0);
                let (deletion, publication) = timeout(WAIT, async {
                    tokio::join!(f.remove(), async {
                        gate.entered.await.unwrap();
                        let publication = f.publish(owner).await;
                        gate.release.send(Ok(())).unwrap();
                        publication
                    })
                })
                .await
                .unwrap();
                deletion.unwrap();
                let refusal = publication.unwrap_err();
                let refusal = if matches!(owner, Owner::Chat) {
                    let Some(RegistryError::Reference(cause)) =
                        refusal.downcast_ref::<RegistryError>()
                    else {
                        panic!("expected the chat registry's admission refusal: {refusal}");
                    };
                    cause.as_ref()
                } else {
                    refusal.as_ref()
                };
                assert_code(refusal, ErrorCode::API_PROVIDER_UNAVAILABLE);
            }
        })
        .await;
}

#[tokio::test]
async fn a_rejected_s_publication_releases_its_reservation() {
    LocalSet::new()
        .run_until(async {
            for owner in Owner::ALL {
                let f = Fixture::new().await;
                let gate = hold_rename(&f.root.path().join(owner.file()), 0);
                let (publication, ()) = timeout(WAIT, async {
                    tokio::join!(f.publish(owner), async {
                        gate.entered.await.unwrap();
                        gate.release
                            .send(Err(io::Error::other("Synthetic rename failure")))
                            .unwrap();
                    })
                })
                .await
                .unwrap();
                assert!(
                    publication
                        .unwrap_err()
                        .to_string()
                        .contains("Synthetic rename failure")
                );
                f.remove().await.unwrap();
                assert!(f.store.get_api_provider(&f.provider.id).unwrap().is_none());
            }
        })
        .await;
}

#[tokio::test]
async fn an_uncertain_s_publication_retains_possible_durable_references() {
    LocalSet::new()
        .run_until(async {
            for owner in [Owner::Settings, Owner::Schedule, Owner::Chat] {
                let f = Fixture::new().await;
                let fault = fail_directory_sync(f.root.path());
                match owner {
                    Owner::Chat => assert!(matches!(
                        f.publish(owner).await.unwrap(),
                        Some(RegistryDurability::Unknown)
                    )),
                    _ => assert!(
                        f.publish(owner)
                            .await
                            .unwrap_err()
                            .to_string()
                            .contains("Injected directory sync failure")
                    ),
                }
                drop(fault);
                let disk = tokio::fs::read_to_string(f.root.path().join(owner.file()))
                    .await
                    .unwrap();
                assert!(disk.contains(&f.provider.id));
                f.in_use().await;
            }
        })
        .await;
}

#[tokio::test]
async fn an_uncertain_handoff_retains_provider_references_while_confirming_the_same_decision() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            let fault = fail_directory_sync(f.root.path());
            let path = f.root.path().join(Owner::Handoff.file());
            let gate = hold_rename(&path, 1);
            let (publication, first) = timeout(WAIT, async {
                tokio::join!(f.publish(Owner::Handoff), async {
                    gate.entered.await.unwrap();
                    let first = tokio::fs::read(&path).await.unwrap();
                    assert!(!f.journal.has_pending(CHAT));
                    f.in_use().await;
                    drop(fault);
                    gate.release.send(Ok(())).unwrap();
                    first
                })
            })
            .await
            .unwrap();
            publication.unwrap();
            assert!(f.journal.has_pending(CHAT));
            assert_eq!(tokio::fs::read(path).await.unwrap(), first);
            f.in_use().await;
        })
        .await;
}

#[tokio::test]
async fn removing_the_last_chat_reference_retains_disk_protection_until_confirmed_s() {
    LocalSet::new()
        .run_until(async {
            for (before_rename_failure, uncertain) in [(false, false), (true, false), (false, true)]
            {
                let f = Fixture::new().await;
                f.publish(Owner::Chat).await.unwrap();
                assert!(
                    f.chats
                        .remove_chat(CHAT, ChatRemovalReason::StartCompensation)
                        .unwrap()
                );
                f.in_use().await;
                let gate = hold_rename(&f.root.path().join(Owner::Chat.file()), 0);
                let fault = uncertain.then(|| fail_directory_sync(f.root.path()));
                let (flushed, ()) = timeout(WAIT, async {
                    tokio::join!(f.chats.flush(), async {
                        gate.entered.await.unwrap();
                        f.in_use().await;
                        gate.release
                            .send(if before_rename_failure {
                                Err(io::Error::other("Synthetic rename failure"))
                            } else {
                                Ok(())
                            })
                            .unwrap();
                    })
                })
                .await
                .unwrap();
                drop(fault);
                if before_rename_failure || uncertain {
                    assert!(flushed.is_err());
                    f.in_use().await;
                    f.chats.flush().await.unwrap();
                } else {
                    flushed.unwrap();
                }
                f.remove().await.unwrap();
            }
        })
        .await;
}

#[tokio::test]
async fn unknown_historical_provider_references_can_be_retained_and_removed_without_reauthorization()
 {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            f.publish(Owner::Settings).await.unwrap();
            f.store
                .delete_api_provider(f.provider.id.clone(), f.provider.revision, |_| Ok(false))
                .await
                .unwrap();
            f.update_settings(json!({"promptRefinement":{}}))
                .await
                .unwrap();
            assert!(f.settings.references_api_provider(&f.provider.id));
            f.update_settings(json!({"chatTitle":{}})).await.unwrap();
            assert!(!f.settings.references_api_provider(&f.provider.id));
            assert!(f.store.get_api_provider(&f.provider.id).unwrap().is_none());
            let mut replacement = new_chat("1767225600000001", f.root.path());
            replacement.entry.api_provider_id = NonEmptyTrimmedString::new(f.provider.id.clone());
            let error = f.chats.add_chat(replacement).unwrap_err();
            assert!(error.to_string().contains("unavailable"));
        })
        .await;
}
