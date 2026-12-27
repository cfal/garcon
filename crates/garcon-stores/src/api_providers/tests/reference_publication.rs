use std::time::Duration;

use garcon_base::json_file_store::testing::fail_directory_sync;
use garcon_contract::{
    api_providers::{ApiProtocol, ApiProviderTemplateId, ModelDiscoveryKind},
    scheduled_prompts::normalize_scheduled_prompt,
};
use tokio::time::timeout;

use crate::{
    api_providers::store::{CreateApiProviderInput, StoredApiProvider},
    scheduled_prompts::store::{ScheduledPromptStore, ScheduledPromptStoreOptions},
    settings::{SettingsStore, SettingsStoreOptions},
};

use super::*;

#[derive(Clone, Copy, Debug)]
enum Target {
    Settings,
    Schedule,
}

impl Target {
    fn filename(self) -> &'static str {
        match self {
            Self::Settings => "project-settings.json",
            Self::Schedule => "scheduled-prompts.json",
        }
    }
}

#[derive(Default)]
struct GatedWriter {
    hold_next: Cell<bool>,
    writing: Notify,
    release: Notify,
    disk: JsonFileStore,
}

#[async_trait::async_trait(?Send)]
impl<T: Serialize> StoredJsonWriter<T> for GatedWriter {
    async fn replace_json(
        &self,
        path: &Path,
        value: &T,
        check: &ReplacementCheck<'_>,
    ) -> std::result::Result<(), AtomicWriteFailure> {
        if self.hold_next.replace(false) {
            self.writing.notify_one();
            self.release.notified().await;
        }
        self.disk.replace_json(path, value, check).await
    }
}

struct Fixture {
    _root: tempfile::TempDir,
    workspace: std::path::PathBuf,
    store: Rc<ApiProviderStore>,
    writer: Rc<GatedWriter>,
    provider: StoredApiProvider,
    settings: Rc<SettingsStore>,
    schedules: Rc<ScheduledPromptStore>,
}

impl Fixture {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config");
        let workspace = root.path().join("workspace");
        let writer = Rc::new(GatedWriter::default());
        let store = ApiProviderStore::open_with_writer(
            config.to_str().unwrap(),
            Rc::new(SystemClock),
            writer.clone(),
        )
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
        let settings = SettingsStore::open(
            workspace.to_str().unwrap(),
            SettingsStoreOptions {
                retain_provider_references: Some(retain.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let schedules = Rc::new(ScheduledPromptStore::new(
            workspace.to_str().unwrap(),
            ScheduledPromptStoreOptions {
                retain_provider_references: Some(retain),
                ..Default::default()
            },
            Rc::new(SystemClock),
        ));
        schedules.init().await.unwrap();
        Self {
            _root: root,
            workspace,
            store,
            writer,
            provider,
            settings,
            schedules,
        }
    }

    async fn publish(&self, target: Target) -> Result<()> {
        let mut selection = json!({
            "agentId":"test","model":"synthetic-model","apiProviderId":self.provider.id,
            "modelEndpointId":self.provider.endpoints[0].id,"modelProtocol":"openai-compatible",
        });
        match target {
            Target::Settings => {
                let patch = json!({"chatTitle":selection});
                self.settings
                    .set_ui_settings(patch.as_object().unwrap())
                    .await?;
            }
            Target::Schedule => {
                selection.as_object_mut().unwrap().extend(
                    json!({
                        "type":"new-chat","projectPath":self.workspace,"permissionMode":"default",
                        "thinkingMode":"none","agentSettingsById":{},"tags":[],
                        "preambleChoice":{"mode":"defaults"},
                    })
                    .as_object()
                    .unwrap()
                    .clone(),
                );
                let prompt = normalize_scheduled_prompt(&json!({
                    "id":"33333333-3333-4333-8333-333333333333","prompt":"Synthetic prompt",
                    "schedule":{"type":"once","nextRunAt":"2099-01-01T00:00:00.000Z"},
                    "target":selection,"createdAt":"2026-01-01T00:00:00.000Z",
                    "updatedAt":"2026-01-01T00:00:00.000Z",
                }))
                .expect("valid scheduled prompt fixture");
                self.schedules
                    .create(prompt, self.schedules.revision())
                    .await?;
            }
        }
        Ok(())
    }

    async fn remove(&self) -> Result<()> {
        let (settings, schedules) = (self.settings.clone(), self.schedules.clone());
        self.store
            .delete_api_provider(
                self.provider.id.clone(),
                self.provider.revision,
                move |id| {
                    Ok(settings.references_api_provider(id)
                        || schedules.references_api_provider(id))
                },
            )
            .await
    }

    fn assert_provider_present(&self, present: bool) {
        assert_eq!(
            self.store
                .get_api_provider(&self.provider.id)
                .unwrap()
                .is_some(),
            present
        );
    }
}

fn assert_error(error: impl Into<Box<dyn std::error::Error>>, code: ErrorCode) {
    let error: Box<dyn std::error::Error> = error.into();
    assert_eq!(
        as_domain_error(error.as_ref())
            .unwrap_or_else(|| panic!("{error}"))
            .code,
        code
    );
}

#[tokio::test]
async fn an_editor_read_waits_for_a_create_whose_caller_disconnected_and_reports_its_access() {
    LocalSet::new()
        .run_until(async {
            let root = tempfile::tempdir().unwrap();
            seed_assignments(root.path()).await;
            let writer = Rc::new(GatedWriter::default());
            let store = ApiProviderStore::open_with_writer(
                root.path(),
                Rc::new(SystemClock),
                writer.clone(),
            )
            .await
            .unwrap();
            let assignments = ApiProviderAssignmentStore::open(root.path().to_str().unwrap())
                .await
                .unwrap();
            assignments
                .bind_executor_retention(Rc::new(|_, _| Ok(ReferenceLease::new(|| {}))))
                .unwrap();
            let access = ApiProviderAccess::new(store, assignments, Rc::new(|id| id == "local"));
            let service = ApiProviderService::new(access);
            writer.hold_next.set(true);
            let caller = tokio::task::spawn_local({
                let service = service.clone();
                async move {
                    let input = json!({"templateId":"custom","label":"Synthetic","endpoint":{
                        "protocol":"openai-compatible","baseUrl":"http://localhost:1234/v1",
                        "apiKey":{"action":"replace","value":"synthetic-disconnected-key"},
                        "defaultModel":"model","models":[]}});
                    service.create(input, "local").await.map(drop)
                }
            });
            timeout(Duration::from_secs(5), writer.writing.notified())
                .await
                .unwrap();
            caller.abort();
            assert!(caller.await.unwrap_err().is_cancelled());
            let mut read = std::pin::pin!(service.editor_snapshot());
            assert!(
                timeout(Duration::from_millis(50), read.as_mut())
                    .await
                    .is_err()
            );
            writer.release.notify_one();
            let snapshot = timeout(Duration::from_secs(5), read)
                .await
                .unwrap()
                .unwrap();
            let snapshot = serde_json::to_value(&snapshot).unwrap();
            assert_eq!(snapshot["providers"][0]["label"], "Synthetic");
            assert_eq!(
                snapshot["assignments"]["assignments"]["local"],
                json!([snapshot["providers"][0]["id"]])
            );
        })
        .await;
}

#[tokio::test]
async fn deletion_fences_new_settings_and_schedule_references_before_they_become_durable() {
    LocalSet::new()
        .run_until(async {
            for target in [Target::Settings, Target::Schedule] {
                let f = Fixture::new().await;
                f.writer.hold_next.set(true);
                let (deletion, publication) = timeout(Duration::from_secs(5), async {
                    tokio::join!(f.remove(), async {
                        f.writer.writing.notified().await;
                        f.assert_provider_present(true);
                        let publication = f.publish(target).await;
                        f.writer.release.notify_one();
                        publication
                    })
                })
                .await
                .unwrap();
                deletion.unwrap();
                assert_error(
                    publication.unwrap_err(),
                    ErrorCode::API_PROVIDER_UNAVAILABLE,
                );
                assert!(!f.workspace.join(target.filename()).exists());
                f.assert_provider_present(false);
            }
        })
        .await;
}

#[tokio::test]
async fn a_rejected_settings_or_schedule_publication_releases_its_reservation() {
    LocalSet::new()
        .run_until(async {
            for target in [Target::Settings, Target::Schedule] {
                let f = Fixture::new().await;
                let blocked = f.workspace.join(target.filename());
                tokio::fs::create_dir(&blocked).await.unwrap();
                f.publish(target).await.unwrap_err();
                assert!(blocked.is_dir());
                f.remove().await.unwrap();
                f.assert_provider_present(false);
            }
        })
        .await;
}

#[tokio::test]
async fn an_uncertain_settings_or_schedule_publication_retains_possible_durable_references() {
    LocalSet::new()
        .run_until(async {
            for target in [Target::Settings, Target::Schedule] {
                let f = Fixture::new().await;
                {
                    let _fault = fail_directory_sync(&f.workspace);
                    let error = f.publish(target).await.unwrap_err();
                    assert!(
                        error
                            .to_string()
                            .contains("Injected directory sync failure"),
                        "{target:?}: {error}"
                    );
                }
                let data = tokio::fs::read_to_string(f.workspace.join(target.filename()))
                    .await
                    .unwrap();
                assert!(data.contains(&f.provider.id), "{target:?}: {data}");
                assert_error(
                    f.remove().await.unwrap_err(),
                    ErrorCode::API_PROVIDER_IN_USE,
                );
                f.assert_provider_present(true);
            }
        })
        .await;
}

#[tokio::test]
async fn historical_settings_references_survive_unrelated_writes_and_can_be_removed() {
    LocalSet::new()
        .run_until(async {
            let f = Fixture::new().await;
            f.publish(Target::Settings).await.unwrap();
            assert_error(
                f.remove().await.unwrap_err(),
                ErrorCode::API_PROVIDER_IN_USE,
            );
            f.store
                .delete_api_provider(f.provider.id.clone(), f.provider.revision, |_| Ok(false))
                .await
                .unwrap();
            f.assert_provider_present(false);
            assert!(f.settings.references_api_provider(&f.provider.id));
            for (patch, expected) in [
                (json!({"promptRefinement":{}}), true),
                (json!({"chatTitle":{}}), false),
            ] {
                f.settings
                    .set_ui_settings(patch.as_object().unwrap())
                    .await
                    .unwrap();
                assert_eq!(f.settings.references_api_provider(&f.provider.id), expected);
            }
            assert_error(
                f.publish(Target::Settings).await.unwrap_err(),
                ErrorCode::API_PROVIDER_UNAVAILABLE,
            );
        })
        .await;
}
